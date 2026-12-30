//! Reads, scales and writes pictures with macOS's own ImageIO and Core Graphics.

use std::ffi::{c_char, c_void};
use std::ptr::{null, null_mut};

type Ref = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

const NO_ALPHA: u32 = 0;
const SKIP_LAST: u32 = 5;
const HIGH_QUALITY: i32 = 3;
const UTF8: u32 = 0x0800_0100;
const FLOAT64: isize = 13;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(r: Ref);
    fn CFDataCreate(alloc: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFDataCreateMutable(alloc: Ref, capacity: isize) -> Ref;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFStringCreateWithCString(alloc: Ref, text: *const c_char, encoding: u32) -> Ref;
    fn CFNumberCreate(alloc: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFDictionaryCreate(
        alloc: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_calls: *const c_void,
        value_calls: *const c_void,
    ) -> Ref;
}

// `ocr` declares some of these with other pointer types.
#[allow(clashing_extern_declarations)]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceCreateDeviceGray() -> *mut c_void;
    fn CGColorSpaceGetNumberOfComponents(space: Ref) -> usize;
    fn CGImageGetColorSpace(image: Ref) -> Ref;
    fn CGImageCreateCopyWithColorSpace(image: Ref, space: Ref) -> Ref;
    fn CGImageGetWidth(image: Ref) -> usize;
    fn CGImageGetHeight(image: Ref) -> usize;
    fn CGDataProviderCreateWithCFData(data: Ref) -> Ref;
    fn CGImageCreate(
        width: usize,
        height: usize,
        bits: usize,
        bits_per_pixel: usize,
        row: usize,
        space: *mut c_void,
        info: u32,
        provider: *mut c_void,
        decode: *const f64,
        smooth: bool,
        intent: i32,
    ) -> *mut c_void;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits: usize,
        row: usize,
        space: Ref,
        info: u32,
    ) -> *mut c_void;
    fn CGContextSetInterpolationQuality(context: *mut c_void, quality: i32);
    fn CGContextDrawImage(context: *mut c_void, rect: Rect, image: Ref);
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImageDestinationLossyCompressionQuality: Ref;
    fn CGImageSourceCreateWithData(data: Ref, options: Ref) -> Ref;
    fn CGImageSourceCreateImageAtIndex(source: Ref, index: usize, options: Ref) -> Ref;
    fn CGImageDestinationCreateWithData(data: Ref, kind: Ref, count: usize, options: Ref) -> Ref;
    fn CGImageDestinationAddImage(destination: Ref, image: Ref, properties: Ref);
    fn CGImageDestinationFinalize(destination: Ref) -> bool;
}

/// Something of Core Foundation's that is released when it is dropped.
struct Owned(Ref);

impl Owned {
    fn new(r: Ref) -> Option<Self> {
        (!r.is_null()).then_some(Self(r))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: Made only from references this side owns, and never null.
        unsafe { CFRelease(self.0) };
    }
}

/// A decoded picture: one byte of gray, or red, green, blue and an unused byte, per pixel.
pub struct Picture {
    image: Owned,
    space: Owned,
    pub width: usize,
    pub height: usize,
    /// 1 for gray, 3 for color.
    pub channels: usize,
}

impl Picture {
    pub fn from_jpeg(bytes: &[u8]) -> Option<Self> {
        // SAFETY: Every reference is checked and released by `Owned`; the bytes are copied.
        unsafe {
            let data = Owned::new(CFDataCreate(null(), bytes.as_ptr(), bytes.len() as isize))?;
            let source = Owned::new(CGImageSourceCreateWithData(data.0, null()))?;
            let image = Owned::new(CGImageSourceCreateImageAtIndex(source.0, 0, null()))?;
            let (width, height) = (CGImageGetWidth(image.0), CGImageGetHeight(image.0));
            // Drawing in the picture's own colors leaves its values as they are.
            let channels = CGColorSpaceGetNumberOfComponents(CGImageGetColorSpace(image.0));
            let space = device_space(channels)?;
            let image = Owned::new(CGImageCreateCopyWithColorSpace(image.0, space.0))?;
            Some(Self { image, space, width, height, channels })
        }
    }

    /// `samples` holds `channels` bytes per pixel.
    pub fn from_samples(samples: &[u8], width: usize, height: usize, channels: usize) -> Option<Self> {
        let row = width.checked_mul(channels)?;
        let samples = samples.get(..row.checked_mul(height)?)?;
        let space = device_space(channels)?;
        // SAFETY: The length was checked above, and the bytes are copied.
        unsafe {
            let data = Owned::new(CFDataCreate(null(), samples.as_ptr(), samples.len() as isize))?;
            let provider = Owned::new(CGDataProviderCreateWithCFData(data.0))?;
            let image = Owned::new(CGImageCreate(
                width, height, 8, channels * 8, row, space.0.cast_mut(), NO_ALPHA, provider.0.cast_mut(), null(), false, 0,
            ))?;
            Some(Self { image, space, width, height, channels })
        }
    }

    /// The pixels at another size, with `channels` bytes each.
    pub fn scaled(&self, width: usize, height: usize) -> Option<Vec<u8>> {
        let bytes = if self.channels == 1 { 1 } else { 4 };
        let mut pixels = vec![0_u8; width.checked_mul(height)?.checked_mul(bytes)?];
        let info = if self.channels == 1 { NO_ALPHA } else { SKIP_LAST };
        // SAFETY: The context draws into `pixels`, which is large enough and outlives it.
        unsafe {
            let context = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(), width, height, 8, width * bytes, self.space.0, info,
            );
            let owned = Owned::new(context)?;
            CGContextSetInterpolationQuality(context, HIGH_QUALITY);
            CGContextDrawImage(context, Rect { x: 0.0, y: 0.0, w: width as f64, h: height as f64 }, self.image.0);
            drop(owned);
        }
        if bytes == 4 {
            let (quads, _) = pixels.as_chunks::<4>();
            pixels = quads.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        }
        Some(pixels)
    }

    /// As a JPEG without anything but the picture in it.
    pub fn to_jpeg(&self, quality: f64) -> Option<Vec<u8>> {
        // SAFETY: Every reference is checked and released by `Owned`.
        unsafe {
            let out = Owned::new(CFDataCreateMutable(null(), 0))?;
            let kind = Owned::new(CFStringCreateWithCString(null(), c"public.jpeg".as_ptr(), UTF8))?;
            let to = Owned::new(CGImageDestinationCreateWithData(out.0, kind.0, 1, null()))?;
            let number = Owned::new(CFNumberCreate(null(), FLOAT64, (&raw const quality).cast()))?;
            let properties = Owned::new(CFDictionaryCreate(
                null(),
                &kCGImageDestinationLossyCompressionQuality,
                &number.0,
                1,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            ))?;
            CGImageDestinationAddImage(to.0, self.image.0, properties.0);
            if !CGImageDestinationFinalize(to.0) {
                return None;
            }
            let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(out.0), CFDataGetLength(out.0) as usize);
            without_extras(bytes)
        }
    }
}

fn device_space(channels: usize) -> Option<Owned> {
    // SAFETY: Plain constructors.
    Owned::new(unsafe {
        match channels {
            1 => CGColorSpaceCreateDeviceGray(),
            3 => CGColorSpaceCreateDeviceRGB(),
            _ => null_mut(),
        }
    })
}

/// Marker, start and end of a part of a JPEG, the marker included.
type Segment = (u8, usize, usize);

/// The segments of a JPEG before its pixels, and where those begin.
fn segments(jpeg: &[u8]) -> Option<(Vec<Segment>, usize)> {
    if !jpeg.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let (mut at, mut found) = (2, Vec::new());
    loop {
        if *jpeg.get(at)? != 0xff {
            return None;
        }
        let marker = *jpeg.get(at + 1)?;
        if marker == 0xff {
            at += 1;
            continue;
        }
        if marker == 0xda {
            return Some((found, at));
        }
        let len = usize::from(u16::from_be_bytes([*jpeg.get(at + 2)?, *jpeg.get(at + 3)?]));
        let end = at + 2 + len;
        if len < 2 || end > jpeg.len() {
            return None;
        }
        found.push((marker, at, end));
        at = end;
    }
}

/// Without previews, color profiles, places and comments. The PDF says what the colors mean.
fn without_extras(jpeg: &[u8]) -> Option<Vec<u8>> {
    let (found, pixels) = segments(jpeg)?;
    let mut out = vec![0xff, 0xd8];
    for (marker, start, end) in found {
        // JFIF and Adobe's note say how the colors are stored.
        if !matches!(marker, 0xe1..=0xed | 0xef | 0xfe) {
            out.extend_from_slice(&jpeg[start..end]);
        }
    }
    out.extend_from_slice(&jpeg[pixels..]);
    Some(out)
}

/// Width, height and number of channels, from the header.
pub fn jpeg_size(jpeg: &[u8]) -> Option<(usize, usize, usize)> {
    let (found, _) = segments(jpeg)?;
    let (_, at, end) = *found.iter().find(|s| matches!(s.0, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf))?;
    let s = &jpeg[at + 4..end];
    let two = |i: usize| Some(usize::from(u16::from_be_bytes([*s.get(i)?, *s.get(i + 1)?])));
    (*s.first()? == 8).then_some(())?;
    Some((two(3)?, two(1)?, usize::from(*s.get(5)?)))
}
