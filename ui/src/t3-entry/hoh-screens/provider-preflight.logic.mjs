export const PI_MAX_IMAGE_BYTES = 4.5 * 1024 * 1024;

/** Local preflight for Pi's base64 image payload limit; keeps the draft intact. */
export function providerAttachmentPreflightError(driver, images) {
  if (driver !== 'pi') return null;
  const totalBytes = images.reduce((total, image) => {
    const size = Number(image?.sizeBytes);
    return total + (Number.isFinite(size) && size > 0 ? size : 0);
  }, 0);
  return totalBytes > PI_MAX_IMAGE_BYTES
    ? 'Pi Agent accepts up to 4.5 MiB of images per message. Remove or resize an image before sending.'
    : null;
}
