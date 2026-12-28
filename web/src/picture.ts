/** Makes a picture small enough for the Hub, and leaves behind what a camera wrote into it, such as the place. */

const LONGEST = 2560;
/** The Hub refuses more than this. */
const MAX_BYTES = 3 * 1024 * 1024;

export const PICTURE_TYPES = 'image/jpeg,image/png,image/webp';

export function fitInto(width: number, height: number, longest = LONGEST): [number, number] {
  const scale = Math.min(1, longest / Math.max(width, height));
  return [Math.max(1, Math.round(width * scale)), Math.max(1, Math.round(height * scale))];
}

/** Null when the browser cannot read the file as a picture. */
export async function shrinkPicture(file: File): Promise<Blob | null> {
  if (!PICTURE_TYPES.split(',').includes(file.type)) return null;
  const picture = await createImageBitmap(file, { imageOrientation: 'from-image' }).catch(() => null);
  if (!picture) return null;
  const canvas = document.createElement('canvas');
  [canvas.width, canvas.height] = fitInto(picture.width, picture.height);
  const ctx = canvas.getContext('2d')!;
  // JPEG has no transparency, so see-through parts get Skein's dark ground.
  ctx.fillStyle = '#1e1f24';
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.imageSmoothingQuality = 'high';
  ctx.drawImage(picture, 0, 0, canvas.width, canvas.height);
  picture.close();
  for (const quality of [0.85, 0.7, 0.5]) {
    const blob = await new Promise<Blob | null>((done) => canvas.toBlob(done, 'image/jpeg', quality));
    if (blob && blob.size <= MAX_BYTES) return blob;
  }
  return null;
}
