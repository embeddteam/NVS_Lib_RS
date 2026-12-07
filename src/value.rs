mod sealed {
    pub trait Sealed {}
}

/// Scalar types supported by the C++ format.
pub trait Scalar: sealed::Sealed + Copy {
    #[doc(hidden)]
    const TAG: u8;
    #[doc(hidden)]
    fn encode(self, out: &mut [u8; 8]);
    #[doc(hidden)]
    fn decode(src: &[u8]) -> Option<Self>;
}

macro_rules! scalar {
    ($ty:ty, $tag:expr) => {
        impl sealed::Sealed for $ty {}
        impl Scalar for $ty {
            const TAG: u8 = $tag;
            fn encode(self, out: &mut [u8; 8]) {
                let bytes = self.to_le_bytes();
                out[..bytes.len()].copy_from_slice(&bytes);
            }
            fn decode(src: &[u8]) -> Option<Self> {
                Some(Self::from_le_bytes(
                    src.get(..core::mem::size_of::<Self>())?.try_into().ok()?,
                ))
            }
        }
    };
}
scalar!(f32, 1);
scalar!(i8, 2);
scalar!(i16, 3);
scalar!(i32, 4);
scalar!(i64, 5);
scalar!(u8, 6);
scalar!(u16, 7);
scalar!(u32, 8);
scalar!(u64, 9);
scalar!(f64, 11);
impl sealed::Sealed for bool {}
impl Scalar for bool {
    const TAG: u8 = 10;
    fn encode(self, out: &mut [u8; 8]) {
        out[0] = self as u8;
    }
    fn decode(src: &[u8]) -> Option<Self> {
        match src.first()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}
