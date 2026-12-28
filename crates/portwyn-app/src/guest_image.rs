use objc2::{AnyThread, rc::Retained};
use objc2_app_kit::{NSBitmapFormat, NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage};
use objc2_foundation::NSSize;
use portwyn_core::guest_png::{self, Rgba};

#[must_use]
pub fn from_png(bytes: &[u8]) -> Option<Retained<NSImage>> {
    from_pixels(&guest_png::decode_icon(bytes)?)
}

#[must_use]
pub fn from_pixels(rgba: &Rgba) -> Option<Retained<NSImage>> {
    let width = isize::try_from(rgba.width).ok()?;
    let height = isize::try_from(rgba.height).ok()?;
    let stride = width.checked_mul(4)?;
    let len = usize::try_from(stride.checked_mul(height)?).ok()?;
    if len == 0 || rgba.pixels.len() != len {
        return None;
    }
    // AppKit owns the destination. The format matches the decoded RGBA bytes.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            width,
            height,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            NSBitmapFormat::AlphaNonpremultiplied,
            stride,
            32,
        )
    }?;
    let data = bitmap.bitmapData();
    if data.is_null() {
        return None;
    }
    unsafe { std::ptr::copy_nonoverlapping(rgba.pixels.as_ptr(), data, len) };
    let size = NSSize::new(f64::from(rgba.width), f64::from(rgba.height));
    bitmap.setSize(size);
    let image = NSImage::initWithSize(NSImage::alloc(), size);
    image.addRepresentation(&bitmap);
    Some(image)
}
