use std::ffi::c_void;
use std::ptr::NonNull;

use slang_rhi_sys::{IMicromap, IMicromapVtbl, IResourceVtbl};

use super::{
    FakeObject, Log, Shared, unexpected1, unexpected2, unknown_vtable, unwinding1, unwinding2,
};

/// A fake `IMicromap`, which holds nothing.
pub(crate) struct FakeMicromap;

static MICROMAP_VTABLE: Shared<IMicromapVtbl> = Shared(IMicromapVtbl {
    base: IResourceVtbl {
        base: unknown_vtable::<()>(),
        getNativeHandle: unwinding2(unexpected2),
    },
    getDesc: unwinding1(unexpected1),
    getDeviceAddress: unwinding1(unexpected1),
});

impl FakeMicromap {
    /// Creates a fake micromap with one reference, which the caller owns.
    pub(crate) fn create(log: &Log, name: &'static str) -> NonNull<IMicromap> {
        FakeObject::create((&raw const MICROMAP_VTABLE).cast::<c_void>(), log, name, ())
    }
}
