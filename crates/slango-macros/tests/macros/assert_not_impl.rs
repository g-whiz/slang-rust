/// Fails to compile when the type implements the trait: naming the item of
/// the helper trait is then ambiguous between its two implementations. It
/// depends on no message of the compiler.
macro_rules! assert_not_impl {
    ($type:ty: $trait:path) => {
        const _: () = {
            trait AmbiguousIfImpl<Marker> {
                fn some_item() {}
            }
            impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
            impl<T: ?Sized + $trait> AmbiguousIfImpl<u8> for T {}
            let _ = <$type as AmbiguousIfImpl<_>>::some_item;
        };
    };
}

pub(crate) use assert_not_impl;
