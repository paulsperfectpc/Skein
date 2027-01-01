//! Embeds the Skein icon and version metadata into `skein-tray.exe` on Windows
//! using the exact same procedural mark from `src/icon.rs` — zero external crates,
//! zero effect on macOS/Linux builds.

#[allow(dead_code)]
#[path = "src/icon.rs"]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let ico_path = out_dir.join("skein.ico");
    let rc_path = out_dir.join("skein.rc");
    let is_msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    // Not `.res`: the GNU linkers know this one by its ending.
    let res_path = out_dir.join(if is_msvc { "skein.res" } else { "skein.o" });

    let rgba = icon::pixels(icon::Look::Connected, false);
    let ico = encode_ico_dib(&rgba, icon::SIZE);
    std::fs::write(&ico_path, ico).expect("write skein.ico");

    let ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "3.3.0".to_string());
    let nums: Vec<u16> = ver
        .split('.')
        .take(3)
        .map(|p| p.split('-').next().unwrap_or("0").parse().unwrap_or(0))
        .collect();
    let (maj, min, pat) = (
        nums.first().copied().unwrap_or(2),
        nums.get(1).copied().unwrap_or(1),
        nums.get(2).copied().unwrap_or(0),
    );
    let rc = format!(
        "1 ICON \"skein.ico\"\n\
         1 VERSIONINFO\n\
         FILEVERSION {maj},{min},{pat},0\n\
         PRODUCTVERSION {maj},{min},{pat},0\n\
         FILEFLAGSMASK 0x3fL\n\
         FILEFLAGS 0x0L\n\
         FILEOS 0x40004L\n\
         FILETYPE 0x1L\n\
         BEGIN\n\
           BLOCK \"StringFileInfo\"\n\
           BEGIN\n\
             BLOCK \"040904b0\"\n\
             BEGIN\n\
               VALUE \"FileDescription\", \"Skein Connect\\0\"\n\
               VALUE \"ProductName\", \"Skein\\0\"\n\
               VALUE \"FileVersion\", \"{ver}\\0\"\n\
               VALUE \"ProductVersion\", \"{ver}\\0\"\n\
               VALUE \"OriginalFilename\", \"skein-tray.exe\\0\"\n\
             END\n\
           END\n\
           BLOCK \"VarFileInfo\"\n\
           BEGIN\n\
             VALUE \"Translation\", 0x0409, 1200\n\
           END\n\
         END\n"
    );
    std::fs::write(&rc_path, rc).expect("write skein.rc");

    if let Some((compiler, kind)) = find_resource_compiler(is_msvc) {
        let ok = match kind {
            RcKind::MsRc => std::process::Command::new(&compiler)
                .current_dir(&out_dir)
                .args(["/nologo", "/fo"])
                .arg(&res_path)
                .arg(&rc_path)
                .status()
                .is_ok_and(|s| s.success()),
            RcKind::Windres => std::process::Command::new(&compiler)
                .current_dir(&out_dir)
                .args(["-i", "skein.rc", "-O", "coff", "-o"])
                .arg(&res_path)
                .status()
                .is_ok_and(|s| s.success()),
            RcKind::Zig => std::process::Command::new(&compiler)
                .current_dir(&out_dir)
                .args(["rc", "/:auto-includes", "none", "/:output-format", "coff", "/:target"])
                .arg(std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default())
                .args(["--", "skein.rc"])
                .arg(&res_path)
                .status()
                .is_ok_and(|s| s.success()),
        };
        if ok && res_path.exists() {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        } else {
            println!("cargo:warning=skein-tray resource compiler ({}) failed; using runtime window icon only", compiler.display());
        }
    } else {
        println!("cargo:warning=no Windows resource compiler (rc.exe / llvm-rc / windres / zig) found; skein-tray will use runtime window icon only");
    }
}

enum RcKind {
    MsRc,
    Windres,
    /// What builds the release on a Mac.
    Zig,
}

fn find_resource_compiler(is_msvc: bool) -> Option<(std::path::PathBuf, RcKind)> {
    let probe = |name: &str| {
        std::process::Command::new(name)
            .arg(if name.contains("windres") { "--version" } else { "/?" })
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok()
    };

    if is_msvc {
        if probe("rc.exe") {
            return Some((std::path::PathBuf::from("rc.exe"), RcKind::MsRc));
        }
        // Locate Windows SDK rc.exe directly when building outside a Developer Prompt.
        let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => "arm64",
            Ok("x86") => "x86",
            _ => "x64",
        };
        for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Ok(pf) = std::env::var(env_key) {
                let kits = std::path::PathBuf::from(pf).join("Windows Kits").join("10").join("bin");
                if let Ok(entries) = std::fs::read_dir(&kits) {
                    let mut versions: Vec<_> = entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.join(arch).join("rc.exe").is_file())
                        .collect();
                    versions.sort();
                    if let Some(latest) = versions.pop() {
                        return Some((latest.join(arch).join("rc.exe"), RcKind::MsRc));
                    }
                }
            }
        }
        if probe("llvm-rc") {
            return Some((std::path::PathBuf::from("llvm-rc"), RcKind::MsRc));
        }
    } else {
        for cand in ["x86_64-w64-mingw32-windres", "windres"] {
            if probe(cand) {
                return Some((std::path::PathBuf::from(cand), RcKind::Windres));
            }
        }
        if probe("zig") {
            return Some((std::path::PathBuf::from("zig"), RcKind::Zig));
        }
    }
    None
}

/// Encodes a square 32-bit RGBA bitmap as a standard single-image Windows `.ico` (DIB BMP payload).
fn encode_ico_dib(rgba: &[u8], size: u32) -> Vec<u8> {
    let w = size as usize;
    let h = size as usize;
    let and_stride = w.div_ceil(32) * 4;
    let xor_len = w * h * 4;
    let and_len = and_stride * h;
    let dib_len = 40 + xor_len + and_len;

    let mut out = Vec::with_capacity(6 + 16 + dib_len);
    // ICONDIR
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    out.extend_from_slice(&1u16.to_le_bytes()); // count = 1
    // ICONDIRENTRY
    out.push(if size >= 256 { 0 } else { size as u8 });
    out.push(if size >= 256 { 0 } else { size as u8 });
    out.push(0); // color count
    out.push(0); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bpp
    out.extend_from_slice(&(dib_len as u32).to_le_bytes()); // bytes in resource
    out.extend_from_slice(&22u32.to_le_bytes()); // image offset
    // BITMAPINFOHEADER (40 bytes; height = 2*h for XOR + AND masks)
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bit count
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&((xor_len + and_len) as u32).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    // XOR bitmap: bottom-up BGRA
    for y in (0..h).rev() {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            out.push(rgba[idx + 2]);
            out.push(rgba[idx + 1]);
            out.push(rgba[idx]);
            out.push(rgba[idx + 3]);
        }
    }
    // AND mask: 1 bit per pixel, bottom-up, set bit = transparent (alpha == 0)
    for y in (0..h).rev() {
        let mut row = vec![0u8; and_stride];
        for x in 0..w {
            let alpha = rgba[(y * w + x) * 4 + 3];
            if alpha == 0 {
                row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
        out.extend_from_slice(&row);
    }
    out
}
