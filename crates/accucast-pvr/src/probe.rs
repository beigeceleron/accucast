//! Enumerate Vulkan devices and check the properties the renderer depends on.

use anyhow::{Context, Result};
use ash::vk;
use std::ffi::CStr;

#[derive(Debug, Clone)]
pub struct DeviceReport {
    pub name: String,
    pub device_type: vk::PhysicalDeviceType,
    pub api_version: (u32, u32, u32),
    pub max_compute_shared_memory: u32,
    pub max_workgroup_invocations: u32,
    pub subgroup_size: u32,
    pub shader_int16: bool,
    pub shader_int64: bool,
    pub has_compute_queue: bool,
}

impl DeviceReport {
    /// Device meets the project's portability baseline.
    pub fn meets_baseline(&self) -> bool {
        self.api_version >= (1, 2, 0)
            && self.max_compute_shared_memory >= super::tile_budget::TOTAL_BYTES as u32
            && self.max_workgroup_invocations >= 1024
            && self.has_compute_queue
    }
}

pub fn probe() -> Result<Vec<DeviceReport>> {
    let entry = unsafe { ash::Entry::load() }.context("loading libvulkan")?;
    let app = vk::ApplicationInfo::default()
        .application_name(c"accucast-pvr probe")
        .api_version(vk::API_VERSION_1_2);
    // Needed so MoltenVK devices are enumerated on macOS.
    let portability = [ash::khr::portability_enumeration::NAME.as_ptr()];
    let has_portability = unsafe { entry.enumerate_instance_extension_properties(None)? }
        .iter()
        .any(|e| e.extension_name_as_c_str() == Ok(ash::khr::portability_enumeration::NAME));
    let mut ci = vk::InstanceCreateInfo::default().application_info(&app);
    if has_portability {
        ci = ci.enabled_extension_names(&portability).flags(vk::InstanceCreateFlags::ENUMERATE_PORTABILITY_KHR);
    }
    let instance = unsafe { entry.create_instance(&ci, None)? };
    let mut out = Vec::new();
    for pd in unsafe { instance.enumerate_physical_devices()? } {
        let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
        let mut props2 = vk::PhysicalDeviceProperties2::default().push_next(&mut subgroup);
        unsafe { instance.get_physical_device_properties2(pd, &mut props2) };
        let p = props2.properties;
        let f = unsafe { instance.get_physical_device_features(pd) };
        let queues = unsafe { instance.get_physical_device_queue_family_properties(pd) };
        out.push(DeviceReport {
            name: unsafe { CStr::from_ptr(p.device_name.as_ptr()) }.to_string_lossy().into_owned(),
            device_type: p.device_type,
            api_version: (
                vk::api_version_major(p.api_version),
                vk::api_version_minor(p.api_version),
                vk::api_version_patch(p.api_version),
            ),
            max_compute_shared_memory: p.limits.max_compute_shared_memory_size,
            max_workgroup_invocations: p.limits.max_compute_work_group_invocations,
            subgroup_size: subgroup.subgroup_size,
            shader_int16: f.shader_int16 != 0,
            shader_int64: f.shader_int64 != 0,
            has_compute_queue: queues.iter().any(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE)),
        });
    }
    unsafe { instance.destroy_instance(None) };
    Ok(out)
}
