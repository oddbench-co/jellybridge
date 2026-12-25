//! A sizing hint for libplacebo. The GL vendor and the
//! hardware decoder need not identify the Vulkan device. With host frames
//! and no explicitly supplied device FFmpeg uses Vulkan device zero.
//! This is never used to infer colour support or to select a driver.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use libloading::Library;

pub fn prefer_native_size() -> bool {
    static DISCRETE: OnceLock<bool> = OnceLock::new();
    *DISCRETE.get_or_init(|| {
        let discrete = discrete_device();
        tracing::debug!(?discrete, "default Vulkan device for conversion sizing");
        discrete.unwrap_or_else(|| !super::render::software_gl())
    })
}

type Handle = *mut c_void;
type Create = unsafe extern "system" fn(*const InstanceInfo, *const c_void, *mut Handle) -> i32;
type Destroy = unsafe extern "system" fn(Handle, *const c_void);
type Enumerate = unsafe extern "system" fn(Handle, *mut u32, *mut Handle) -> i32;
type Properties = unsafe extern "system" fn(Handle, *mut DeviceProperties);

#[repr(C)]
struct InstanceInfo {
    kind: u32,
    next: *const c_void,
    flags: u32,
    app: *const c_void,
    layer_count: u32,
    layers: *const *const i8,
    extension_count: u32,
    extensions: *const *const i8,
}

// Only the fixed prefix of Vulkan 1.0 VkPhysicalDeviceProperties is
// consumed. Leave aligned storage for the rest (824 bytes total on LP64).
#[repr(C, align(8))]
struct DeviceProperties {
    versions_and_ids: [u32; 4],
    device_type: u32,
    remaining: [u8; 1024],
}

fn discrete_device() -> Option<bool> {
    const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
    const VK_INCOMPLETE: i32 = 5;
    const VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: u32 = 2;
    let info = InstanceInfo {
        kind: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        next: null(),
        flags: 0,
        app: null(),
        layer_count: 0,
        layers: null(),
        extension_count: 0,
        extensions: null(),
    };
    // SAFETY: Vulkan 1.0 loader ABI, no extensions, surfaces or callbacks.
    // Resolve every symbol before creating the instance, and destroy it
    // before dropping the library. Request storage for exactly one handle.
    unsafe {
        let lib = Library::new("libvulkan.so.1").ok()?;
        let create = lib.get::<Create>(b"vkCreateInstance\0").ok()?;
        let destroy = lib.get::<Destroy>(b"vkDestroyInstance\0").ok()?;
        let enumerate = lib.get::<Enumerate>(b"vkEnumeratePhysicalDevices\0").ok()?;
        let properties = lib
            .get::<Properties>(b"vkGetPhysicalDeviceProperties\0")
            .ok()?;
        let mut instance = null_mut();
        if create(&info, null(), &mut instance) != 0 {
            return None;
        }
        let mut device = null_mut();
        let mut count = 1;
        let status = enumerate(instance, &mut count, &mut device);
        let result = if matches!(status, 0 | VK_INCOMPLETE) && count == 1 && !device.is_null() {
            let mut props = DeviceProperties {
                versions_and_ids: [0; 4],
                device_type: 0,
                remaining: [0; 1024],
            };
            properties(device, &mut props);
            Some(props.device_type == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU)
        } else {
            None
        };
        destroy(instance, null());
        result
    }
}
