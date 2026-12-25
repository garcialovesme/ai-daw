//! A VST3 plug-in that misbehaves in the way `AIDAW_BAD_PLUGIN` names:
//!
//! - `refuse`: says that it cannot start, and crashes when it is released after that, as
//!   Pigments 4.1.1 does when its shared files are missing;
//! - `crash`: crashes while it starts.
//!
//! Without the variable it only refuses to start.

use std::ffi::{c_char, c_void};

use vst3::{Class, ComWrapper, Steinberg::Vst::*, Steinberg::*};

const CLASS_ID: TUID = [0x2A; 16];

struct Component;

fn crash() {
    // SAFETY: none; this is the crash.
    unsafe { std::ptr::write_volatile(8 as *mut u32, 1) }
}

impl Class for Component {
    type Interfaces = (IComponent,);
}

impl Drop for Component {
    fn drop(&mut self) {
        if std::env::var_os("AIDAW_BAD_PLUGIN").is_some() {
            crash();
        }
    }
}

impl IPluginBaseTrait for Component {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        if std::env::var("AIDAW_BAD_PLUGIN").as_deref() == Ok("crash") {
            crash();
        }
        kResultFalse
    }

    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Component {
    unsafe fn getControllerClassId(&self, _class: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kNotImplemented
    }
    unsafe fn getBusCount(&self, _media: MediaType, _dir: BusDirection) -> int32 {
        0
    }
    unsafe fn getBusInfo(
        &self,
        _media: MediaType,
        _dir: BusDirection,
        _index: int32,
        _bus: *mut BusInfo,
    ) -> tresult {
        kInvalidArgument
    }
    unsafe fn getRoutingInfo(&self, _in: *mut RoutingInfo, _out: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(
        &self,
        _media: MediaType,
        _dir: BusDirection,
        _index: int32,
        _state: TBool,
    ) -> tresult {
        kInvalidArgument
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kNotImplemented
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kNotImplemented
    }
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory,);
}

fn copy(text: &str, to: &mut [c_char]) {
    for (to, from) in to.iter_mut().zip(text.bytes()) {
        *to = from as c_char;
    }
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        *info = std::mem::zeroed();
        copy("AI DAW tests", &mut (*info).vendor);
        kResultOk
    }

    unsafe fn countClasses(&self) -> int32 {
        1
    }

    unsafe fn getClassInfo(&self, _index: int32, info: *mut PClassInfo) -> tresult {
        *info = std::mem::zeroed();
        (*info).cid = CLASS_ID;
        (*info).cardinality = 0x7FFF_FFFF;
        copy("Audio Module Class", &mut (*info).category);
        copy("Bad Plugin", &mut (*info).name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        _class: FIDString,
        _interface: FIDString,
        object: *mut *mut c_void,
    ) -> tresult {
        let component = ComWrapper::new(Component).to_com_ptr::<IComponent>().unwrap();
        *object = component.into_raw().cast();
        kResultOk
    }
}

#[no_mangle]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory).to_com_ptr::<IPluginFactory>().unwrap().into_raw()
}

#[cfg(target_os = "linux")]
#[no_mangle]
extern "system" fn ModuleEntry(_library: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "linux")]
#[no_mangle]
extern "system" fn ModuleExit() -> bool {
    true
}
