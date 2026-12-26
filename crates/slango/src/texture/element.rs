use std::borrow::Cow;

pub(crate) use sealed::{SealedTextureElement, TexelData, TexelScalar};

use crate::error::{Error, ErrorKind, Result};

mod sealed {
    use std::fmt;

    /// The scalar type of the numbers of a texel in memory.
    #[expect(
        unnameable_types,
        reason = "it appears only in the constant of the supertrait that seals `TextureElement`"
    )]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TexelScalar {
        U8,
        U16,
        U32,
        I32,
        F32,
    }

    /// The numbers that hold one texel in memory.
    #[expect(
        unnameable_types,
        reason = "it appears only in the constant of the supertrait that seals `TextureElement`"
    )]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct TexelData {
        pub scalar: TexelScalar,
        pub channels: u32,
    }

    impl TexelData {
        /// Returns the number of bytes of one texel.
        pub(crate) fn size(self) -> u32 {
            let scalar = match self.scalar {
                TexelScalar::U8 => 1,
                TexelScalar::U16 => 2,
                TexelScalar::U32 | TexelScalar::I32 | TexelScalar::F32 => 4,
            };
            scalar * self.channels
        }
    }

    impl fmt::Display for TexelData {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            let name = match self.scalar {
                TexelScalar::U8 => "u8",
                TexelScalar::U16 => "u16",
                TexelScalar::U32 => "u32",
                TexelScalar::I32 => "i32",
                TexelScalar::F32 => "f32",
            };
            match self.channels {
                1 => f.write_str(name),
                channels => write!(f, "[{name}; {channels}]"),
            }
        }
    }

    #[expect(
        unnameable_types,
        reason = "the supertrait that seals `TextureElement` is private so that no other crate implements it"
    )]
    pub trait SealedTextureElement: Sized {
        const DATA: TexelData;

        /// Returns the memory of `texels` when their scalars are bytes, and
        /// `None` when their bytes need a conversion.
        fn as_bytes(texels: &[Self]) -> Option<&[u8]>;

        fn write_bytes(&self, out: &mut Vec<u8>);

        fn read_bytes(bytes: &[u8]) -> Option<Self>;
    }
}

/// A Rust type that holds one texel of a texture in the data that
/// [`Texture::from_data`](crate::Texture::from_data) and
/// [`Texture::write_level`](crate::Texture::write_level) take and
/// [`Texture::read_level`](crate::Texture::read_level) returns.
///
/// The type matches the channels of the [`TextureFormat`](crate::TextureFormat)
/// of the texture in their order:
///
/// | Element | Formats |
/// | --- | --- |
/// | `u8`, `[u8; 2]`, `[u8; 4]` | The formats of 1, 2, and 4 channels of 8 bits |
/// | `u16`, `[u16; 2]`, `[u16; 4]` | `R16Uint`, and the floating-point formats of 16 bits, whose numbers are given as their bits |
/// | `u32`, `[u32; 2]`, `[u32; 4]` | The formats of unsigned integers of 32 bits, and `u32` for the packed bits of `R11G11B10Float` |
/// | `i32`, `[i32; 2]`, `[i32; 4]` | The formats of signed integers of 32 bits, of which none has 2 channels |
/// | `f32`, `[f32; 2]`, `[f32; 4]` | The floating-point formats of 32 bits |
///
/// This trait is sealed, so code outside this crate cannot implement it. It is
/// used only as a generic bound, not as a trait object.
///
/// # Examples
///
/// See the example of [`Texture::from_data`](crate::Texture::from_data).
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a texel of a texture",
    label = "not a texel of a `Texture`",
    note = "the texels are `u8`, `u16`, `u32`, `i32`, `f32`, and arrays of 2 or 4 of them"
)]
pub trait TextureElement: SealedTextureElement + Copy + Send + Sync + 'static {}

macro_rules! texels {
    ($($scalar:ident: $variant:ident, $as_bytes:expr);*) => {
        $(
            impl SealedTextureElement for $scalar {
                const DATA: TexelData = TexelData {
                    scalar: TexelScalar::$variant,
                    channels: 1,
                };

                fn as_bytes(texels: &[Self]) -> Option<&[u8]> {
                    $as_bytes(texels)
                }

                fn write_bytes(&self, out: &mut Vec<u8>) {
                    out.extend_from_slice(&self.to_le_bytes());
                }

                fn read_bytes(bytes: &[u8]) -> Option<Self> {
                    bytes.try_into().ok().map(Self::from_le_bytes)
                }
            }

            impl TextureElement for $scalar {}

            texels!(@array $scalar: $variant, 2);
            texels!(@array $scalar: $variant, 4);
        )*
    };
    (@array $scalar:ident: $variant:ident, $channels:literal) => {
        impl SealedTextureElement for [$scalar; $channels] {
            const DATA: TexelData = TexelData {
                scalar: TexelScalar::$variant,
                channels: $channels,
            };

            fn as_bytes(texels: &[Self]) -> Option<&[u8]> {
                $scalar::as_bytes(texels.as_flattened())
            }

            fn write_bytes(&self, out: &mut Vec<u8>) {
                for scalar in self {
                    scalar.write_bytes(out);
                }
            }

            fn read_bytes(bytes: &[u8]) -> Option<Self> {
                let mut texel = Self::default();
                let (scalars, rest) = bytes.as_chunks::<{ size_of::<$scalar>() }>();
                if scalars.len() != $channels || !rest.is_empty() {
                    return None;
                }
                for (out, scalar) in texel.iter_mut().zip(scalars) {
                    *out = $scalar::from_le_bytes(*scalar);
                }
                Some(texel)
            }
        }

        impl TextureElement for [$scalar; $channels] {}
    };
}

texels!(
    u8: U8, Some;
    u16: U16, |_| None;
    u32: U32, |_| None;
    i32: I32, |_| None;
    f32: F32, |_| None
);

/// Returns the bytes of `texels`, one after the other, for `operation`, and
/// fails when they need a copy for which the host has no memory.
///
/// Only texels of `u8` are borrowed. The upload takes little-endian bytes, and
/// the standard library has no safe cast of a slice of wider numbers to bytes,
/// so those are converted in a copy.
pub(crate) fn to_bytes<'t, T: TextureElement>(
    texels: &'t [T],
    operation: &'static str,
) -> Result<Cow<'t, [u8]>> {
    if let Some(bytes) = T::as_bytes(texels) {
        return Ok(Cow::Borrowed(bytes));
    }
    let mut bytes = with_room(size_of_val(texels), operation)?;
    for texel in texels {
        texel.write_bytes(&mut bytes);
    }
    Ok(Cow::Owned(bytes))
}

/// Returns the texels that the backend gave as `bytes` for `operation`, and
/// fails when they are no whole number of texels or the host has no memory for
/// the texels.
pub(crate) fn from_bytes<T: TextureElement>(
    bytes: &[u8],
    operation: &'static str,
) -> Result<Vec<T>> {
    let partial = || {
        Error::new(ErrorKind::Backend, operation).with_detail(format!(
            "the backend returned {} bytes, which are no whole number of texels",
            bytes.len()
        ))
    };
    let chunks = bytes.chunks_exact(size_of::<T>());
    if !chunks.remainder().is_empty() {
        return Err(partial());
    }
    let mut texels = with_room(chunks.len(), operation)?;
    for chunk in chunks {
        texels.push(T::read_bytes(chunk).ok_or_else(partial)?);
    }
    Ok(texels)
}

/// Returns an empty vector with room for `len` elements that hold the texels of
/// a texture, and fails with [`ErrorKind::InvalidArgument`] when the host has no
/// memory for them.
pub(crate) fn with_room<T>(len: usize, operation: &'static str) -> Result<Vec<T>> {
    let mut room = Vec::new();
    room.try_reserve_exact(len).map_err(|error| {
        Error::new(ErrorKind::InvalidArgument, operation)
            .with_detail("the host has no memory for the texels".to_owned())
            .with_source(error)
    })?;
    Ok(room)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::{SealedTextureElement, TextureElement, from_bytes, to_bytes, with_room};
    use crate::error::ErrorKind;
    use crate::texture::TextureFormat;

    fn round_trip<T: TextureElement + PartialEq + std::fmt::Debug>(texels: &[T], bytes: &[u8]) {
        let converted = to_bytes(texels, "convert").expect("a small copy");
        assert_eq!(&*converted, bytes);
        let back = from_bytes::<T>(bytes, "convert").expect("whole texels");
        assert_eq!(back, texels);
        let size = u32::try_from(size_of::<T>()).expect("a small texel");
        assert_eq!(T::DATA.size(), size);
    }

    #[test]
    fn texels_convert_to_their_little_endian_bytes_and_back() {
        round_trip(&[1_u8, 2, 3], &[1, 2, 3]);
        round_trip(&[[0x0102_u16, 0x0304]], &[2, 1, 4, 3]);
        round_trip(&[0x0102_0304_u32], &[4, 3, 2, 1]);
        round_trip(&[[-1_i32, 1]], &[255, 255, 255, 255, 1, 0, 0, 0]);
        round_trip(
            &[[1.0_f32, 0.0, -2.0, 0.5]],
            &[0, 0, 128, 63, 0, 0, 0, 0, 0, 0, 0, 192, 0, 0, 0, 63],
        );
        let error = from_bytes::<[u8; 4]>(&[0; 6], "convert").expect_err("half a texel is left");
        assert_eq!(error.kind(), ErrorKind::Backend);
        assert_eq!(
            error.to_string(),
            "cannot convert: the backend returned 6 bytes, which are no whole number of texels"
        );
    }

    #[test]
    fn texels_of_bytes_are_borrowed() {
        let texels = [[1_u8, 2, 3, 4], [5, 6, 7, 8]];
        let bytes = to_bytes(&texels, "convert").expect("no copy");
        assert!(matches!(bytes, Cow::Borrowed([1, 2, 3, 4, 5, 6, 7, 8])));
        let bytes = to_bytes(&[1_u8, 2], "convert").expect("no copy");
        assert!(matches!(bytes, Cow::Borrowed([1, 2])));
    }

    #[test]
    fn texels_beyond_the_memory_of_the_host_are_an_invalid_argument() {
        let largest = isize::MAX.unsigned_abs();
        for len in [largest, usize::MAX] {
            let error = with_room::<u8>(len, "read a texture").expect_err("no host has it");
            assert_eq!(error.kind(), ErrorKind::InvalidArgument);
            assert_eq!(
                error.to_string(),
                "cannot read a texture: the host has no memory for the texels"
            );
        }
        let room = with_room::<u32>(3, "read a texture").expect("twelve bytes");
        assert!(room.is_empty() && room.capacity() >= 3);
    }

    #[test]
    fn an_element_matches_the_channels_and_the_scalar_of_its_formats_only() {
        assert_eq!(<[u8; 4]>::DATA, TextureFormat::Bgra8UnormSrgb.data());
        assert_eq!(u16::DATA, TextureFormat::R16Float.data());
        assert_eq!(u32::DATA, TextureFormat::R11G11B10Float.data());
        assert_ne!(f32::DATA, TextureFormat::R32Uint.data());
        assert_ne!(<[f32; 2]>::DATA, TextureFormat::Rgba32Float.data());
        assert_eq!(TextureFormat::Rg32Float.data().to_string(), "[f32; 2]");
        assert_eq!(TextureFormat::R8Uint.data().to_string(), "u8");
    }
}
