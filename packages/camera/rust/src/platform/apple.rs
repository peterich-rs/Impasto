#[unsafe(no_mangle)]
extern "C" fn impasto_camera_metrics(id: u64, w: u32, h: u32, min: f32, max: f32, zoom: f32) {
    crate::metrics(id, w, h, min, max, zoom);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn impasto_camera_scan(
    width: usize,
    height: usize,
    stride: usize,
    pixels: *const u8,
    len: usize,
    output: *mut u8,
    capacity: usize,
) -> usize {
    if pixels.is_null()
        || output.is_null()
        || width == 0
        || stride < width
        || width
            .checked_mul(height)
            .is_none_or(|n| n > 16 * 1024 * 1024)
        || stride
            .checked_mul(height)
            .is_none_or(|n| n > len || n > isize::MAX.unsigned_abs())
    {
        return 0;
    }
    // SAFETY: the camera holds the luma plane locked through this call; its stride and length were checked above.
    let bytes = unsafe { std::slice::from_raw_parts(pixels, stride * height) };
    let code = if stride == width {
        crate::scan(width, height, bytes)
    } else {
        let packed: Vec<_> = bytes
            .chunks_exact(stride)
            .flat_map(|row| row[..width].iter().copied())
            .collect();
        crate::scan(width, height, &packed)
    };
    let Some(code) = code.filter(|s| s.len() <= capacity) else {
        return 0;
    };
    // SAFETY: the delegate supplies a separate writable buffer with capacity bytes.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), output, code.len()) };
    code.len()
}
