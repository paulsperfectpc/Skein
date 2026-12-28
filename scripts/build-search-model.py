#!/usr/bin/env python3
"""Makes crates/skein-hub/assets/potion-base-8M from the original model, one byte per number instead of four.

    R=https://huggingface.co/minishlab/potion-base-8M/resolve/bf8b056651a2c21b8d2565580b8569da283cab23
    curl -LO $R/model.safetensors; curl -LO $R/tokenizer.json
    python3 scripts/build-search-model.py <folder with both files>
"""
import array, hashlib, json, pathlib, struct, sys

SHA256 = {
    "model.safetensors": "f65d0f325faadc1e121c319e2faa41170d3fa07d8c89abd48ca5358d9a223de2",
    "tokenizer.json": "e67e803f624fb4d67dea1c730d06e1067e1b14d830e2c2202569e3ef0f70bb50",
}
source = pathlib.Path(sys.argv[1])
target = pathlib.Path(__file__).resolve().parent.parent / "crates/skein-hub/assets/potion-base-8M"
files = {name: (source / name).read_bytes() for name in SHA256}
for name, data in files.items():
    if hashlib.sha256(data).hexdigest() != SHA256[name]:
        sys.exit(f"{name} is not the expected file")

raw = files["model.safetensors"]
header = struct.unpack("<Q", raw[:8])[0]
rows, width = json.loads(raw[8 : 8 + header])["embeddings"]["shape"]
numbers = array.array("f", raw[8 + header :])
vocab = json.loads(files["tokenizer.json"])["model"]["vocab"]
pieces = sorted(vocab, key=vocab.get)
assert sys.byteorder == "little" and len(numbers) == rows * width and [vocab[p] for p in pieces] == list(range(rows))
assert not any("\n" in p for p in pieces)

out = bytearray()
for i in range(rows):
    row = numbers[i * width : (i + 1) * width]
    scale = max(map(abs, row)) / 127 or 1.0
    out += struct.pack("<f", scale) + struct.pack(f"{width}b", *(round(x / scale) for x in row))
target.mkdir(parents=True, exist_ok=True)
(target / "vectors.i8").write_bytes(out)
(target / "pieces.txt").write_text("\n".join(pieces), encoding="utf-8")
print(f"{rows} pieces, {len(out)} bytes")
