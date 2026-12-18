//! A Vulkan device for compute, storage buffers and one-shot dispatches.
//!
//! Kept deliberately plain: host-visible coherent buffers, one queue, a fence per
//! dispatch. The device is chosen by `ACCUCAST_VK_DEVICE` (a substring of its name,
//! e.g. `llvmpipe` to run on the CPU as MoltenVK's 32 KiB shared-memory limit would
//! constrain it), otherwise the first discrete GPU, then integrated, then any.

use anyhow::{Context, Result, bail};
use ash::vk;
use std::ffi::CStr;

pub struct Gpu {
    _entry: ash::Entry,
    instance: ash::Instance,
    pub device: ash::Device,
    pdev: vk::PhysicalDevice,
    queue: vk::Queue,
    pool: vk::CommandPool,
    mem: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
    /// Nanoseconds per timestamp tick, and the GPU time the last `run`/`run_many`
    /// took between its first dispatch's start and its last's end.
    ts_period: f64,
    pub last_gpu_ns: std::cell::Cell<f64>,
    /// Subgroup size control is on.
    pub has_ssc: bool,
}

impl Gpu {
    pub fn new() -> Result<Self> {
        let entry = crate::vk_entry().context("loading libvulkan")?;
        let app = vk::ApplicationInfo::default().application_name(c"accucast-pvr").api_version(vk::API_VERSION_1_2);
        let portability = [ash::khr::portability_enumeration::NAME.as_ptr()];
        let has_portability = unsafe { entry.enumerate_instance_extension_properties(None)? }
            .iter()
            .any(|e| e.extension_name_as_c_str() == Ok(ash::khr::portability_enumeration::NAME));
        let mut ci = vk::InstanceCreateInfo::default().application_info(&app);
        if has_portability {
            ci = ci.enabled_extension_names(&portability).flags(vk::InstanceCreateFlags::ENUMERATE_PORTABILITY_KHR);
        }
        let instance = unsafe { entry.create_instance(&ci, None)? };

        let want = std::env::var("ACCUCAST_VK_DEVICE").ok();
        let mut best: Option<(u32, vk::PhysicalDevice, String, u32)> = None;
        for pd in unsafe { instance.enumerate_physical_devices()? } {
            let p = unsafe { instance.get_physical_device_properties(pd) };
            let name = unsafe { CStr::from_ptr(p.device_name.as_ptr()) }.to_string_lossy().into_owned();
            let Some(qf) = unsafe { instance.get_physical_device_queue_family_properties(pd) }
                .iter()
                .position(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE))
            else {
                continue;
            };
            let rank = match &want {
                Some(w) if name.to_lowercase().contains(&w.to_lowercase()) => 0,
                Some(_) => continue,
                None => match p.device_type {
                    vk::PhysicalDeviceType::DISCRETE_GPU => 1,
                    vk::PhysicalDeviceType::INTEGRATED_GPU => 2,
                    _ => 3,
                },
            };
            if best.as_ref().is_none_or(|b| rank < b.0) {
                best = Some((rank, pd, name, qf as u32));
            }
        }
        let Some((_, pdev, name, qfi)) = best else {
            unsafe { instance.destroy_instance(None) };
            bail!("no Vulkan device with a compute queue{}", want.map(|w| format!(" matching {w:?}")).unwrap_or_default());
        };
        let f = unsafe { instance.get_physical_device_features(pdev) };
        if f.shader_int64 == 0 {
            bail!("{name}: shaderInt64 is required (the renderer's exact double arithmetic is built on it)");
        }
        let prio = [1.0];
        let qci = [vk::DeviceQueueCreateInfo::default().queue_family_index(qfi).queue_priorities(&prio)];
        let features = vk::PhysicalDeviceFeatures::default().shader_int64(true);
        // Subgroup size control (VK_EXT_subgroup_size_control, core in 1.3), where the
        // device has it: lets a pipeline require its SIMD width (see `kernel`).
        let mut ssc = vk::PhysicalDeviceSubgroupSizeControlFeatures::default();
        let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut ssc);
        unsafe { instance.get_physical_device_features2(pdev, &mut f2) };
        let has_ssc = ssc.subgroup_size_control != 0 && ssc.compute_full_subgroups != 0;
        let exts = [ash::ext::subgroup_size_control::NAME.as_ptr()];
        let mut ssc_on = vk::PhysicalDeviceSubgroupSizeControlFeatures::default().subgroup_size_control(true).compute_full_subgroups(true);
        let mut dci = vk::DeviceCreateInfo::default().queue_create_infos(&qci).enabled_features(&features);
        if has_ssc {
            dci = dci.enabled_extension_names(&exts).push_next(&mut ssc_on);
        }
        let device = unsafe { instance.create_device(pdev, &dci, None)? };
        let queue = unsafe { device.get_device_queue(qfi, 0) };
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(qfi).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?
        };
        let mem = unsafe { instance.get_physical_device_memory_properties(pdev) };
        let ts_period = unsafe { instance.get_physical_device_properties(pdev) }.limits.timestamp_period as f64;
        Ok(Self { _entry: entry, instance, device, pdev, queue, pool, mem, name, ts_period, last_gpu_ns: std::cell::Cell::new(0.0), has_ssc })
    }

    pub fn limits(&self) -> vk::PhysicalDeviceLimits {
        unsafe { self.instance.get_physical_device_properties(self.pdev) }.limits
    }

    /// A storage buffer of `size` bytes, zeroed, that the CPU can write: in the GPU's
    /// own memory where the CPU can reach it (a discrete card's BAR window), else in
    /// system memory. What the shaders read should live here: system memory is read
    /// across PCIe on every access.
    pub fn buffer(&self, size: usize) -> Result<Buffer> {
        let dev = vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        self.buffer_with(size, dev).or_else(|_| self.buffer_with(size, host))
    }

    /// A buffer in cached system memory, for the CPU to read what the GPU copies there.
    pub fn readback(&self, size: usize) -> Result<Buffer> {
        let cached = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT | vk::MemoryPropertyFlags::HOST_CACHED;
        self.buffer_with(size, cached)
            .or_else(|_| self.buffer_with(size, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT))
    }

    fn buffer_with(&self, size: usize, flags: vk::MemoryPropertyFlags) -> Result<Buffer> {
        let size = size.max(4) as u64;
        let usage = vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
        let buf = unsafe { self.device.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(usage), None)? };
        let req = unsafe { self.device.get_buffer_memory_requirements(buf) };
        let Some(ty) = (0..self.mem.memory_type_count)
            .find(|&i| req.memory_type_bits & (1 << i) != 0 && self.mem.memory_types[i as usize].property_flags.contains(flags))
        else {
            unsafe { self.device.destroy_buffer(buf, None) };
            anyhow::bail!("no memory type with {flags:?}");
        };
        let memory = match unsafe {
            self.device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(ty), None)
        } {
            Ok(m) => m,
            Err(e) => {
                unsafe { self.device.destroy_buffer(buf, None) };
                return Err(e.into());
            }
        };
        unsafe { self.device.bind_buffer_memory(buf, memory, 0)? };
        let ptr = unsafe { self.device.map_memory(memory, 0, size, vk::MemoryMapFlags::empty())? } as *mut u8;
        // Zeroed once, when created (buffers are reused, and written before they are read).
        unsafe { std::ptr::write_bytes(ptr, 0, size as usize) };
        Ok(Buffer { device: self.device.clone(), buf, memory, ptr, size: size as usize })
    }

    /// A compute pipeline over `nbuf` storage buffers (bindings 0..nbuf of set 0) and
    /// `push` bytes of push constants.
    pub fn kernel(&self, spv: &[u8], nbuf: u32, push: u32) -> Result<Kernel> {
        self.kernel_sized(spv, nbuf, push, None)
    }

    /// `kernel`, with the subgroup (SIMD) size required to be `size` where the device
    /// allows choosing it.
    pub fn kernel_sized(&self, spv: &[u8], nbuf: u32, push: u32, size: Option<u32>) -> Result<Kernel> {
        self.kernel_builder().build(spv, nbuf, push, size)
    }

    /// What building a pipeline needs, to do it on another thread (the driver's
    /// compiler can take minutes over a large shader).
    pub fn kernel_builder(&self) -> KernelBuilder {
        KernelBuilder { device: self.device.clone(), has_ssc: self.has_ssc }
    }
}

/// See [`Gpu::kernel_builder`].
pub struct KernelBuilder {
    device: ash::Device,
    has_ssc: bool,
}

impl KernelBuilder {
    /// [`Gpu::kernel_sized`].
    pub fn build(&self, spv: &[u8], nbuf: u32, push: u32, size: Option<u32>) -> Result<Kernel> {
        let words: Vec<u32> = spv.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
        let d = &self.device;
        unsafe {
            let module = d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)?;
            let bindings: Vec<_> = (0..nbuf)
                .map(|i| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(i)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::COMPUTE)
                })
                .collect();
            let dsl = d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)?;
            let ranges = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::COMPUTE).size(push.max(4))];
            let layouts = [dsl];
            let layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(if push > 0 { &ranges } else { &[] }),
                None,
            )?;
            let mut req = vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default().required_subgroup_size(size.unwrap_or(0));
            let mut stage = vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(c"main");
            if let (Some(_), true) = (size, self.has_ssc) {
                stage = stage.flags(vk::PipelineShaderStageCreateFlags::REQUIRE_FULL_SUBGROUPS).push_next(&mut req);
            }
            let pipeline = d
                .create_compute_pipelines(vk::PipelineCache::null(), &[vk::ComputePipelineCreateInfo::default().stage(stage).layout(layout)], None)
                .map_err(|(_, e)| e)?[0];
            d.destroy_shader_module(module, None);
            let sizes = [vk::DescriptorPoolSize::default().ty(vk::DescriptorType::STORAGE_BUFFER).descriptor_count(nbuf.max(1) * SETS as u32)];
            let dpool = d.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(SETS as u32).pool_sizes(&sizes), None)?;
            let sets = d.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(dpool).set_layouts(&[dsl; SETS]))?;
            Ok(Kernel { device: d.clone(), pipeline, layout, dsl, dpool, sets: [sets[0], sets[1]], nbuf, push })
        }
    }
}

impl Gpu {
    /// Copy `size` bytes of `src` to `dst` on the GPU, and wait.
    pub fn copy(&self, src: &Buffer, dst: &Buffer, size: usize) -> Result<()> {
        self.copy_range(src, dst, 0, size)
    }

    /// Copy bytes `at..at + size` of `src` to the same place in `dst`, and wait.
    pub fn copy_range(&self, src: &Buffer, dst: &Buffer, at: usize, size: usize) -> Result<()> {
        self.copy_to(src, dst, at, at, size)
    }

    /// Copy `size` bytes from `src` at `from` to `dst` at `to`, and wait for it.
    pub fn copy_to(&self, src: &Buffer, dst: &Buffer, from: usize, to: usize, size: usize) -> Result<()> {
        let mut b = self.batch()?;
        b.copy(src, dst, &[(from, to, size)]);
        self.finish(b.submit()?).map(|_| ())
    }

    /// Run `k` over `groups` workgroups with `bufs` bound in order, and wait for it.
    pub fn run(&self, k: &Kernel, bufs: &[&Buffer], push: &[u8], groups: [u32; 3]) -> Result<()> {
        self.run_many(k, bufs, &[(push.to_vec(), groups)])
    }

    /// Several dispatches of `k` in one submission, in order (each sees the last's
    /// writes), and wait for them. Records their GPU time in `last_gpu_ns`.
    pub fn run_many(&self, k: &Kernel, bufs: &[&Buffer], dispatches: &[(Vec<u8>, [u32; 3])]) -> Result<()> {
        self.bind(k, 0, bufs);
        let mut b = self.batch()?;
        b.run(k, 0, dispatches);
        let ns = self.finish(b.submit()?)?;
        self.last_gpu_ns.set(ns);
        Ok(())
    }

    /// Bind `bufs` in order as `k`'s buffers in its set `slot` (of [`SETS`]): what its
    /// dispatches with that slot use, from when they are recorded until they have run.
    /// (So a slot is not bound again with work of it still on its way; the other may be.)
    pub fn bind(&self, k: &Kernel, slot: usize, bufs: &[&Buffer]) {
        assert_eq!(bufs.len() as u32, k.nbuf);
        let infos: Vec<[vk::DescriptorBufferInfo; 1]> = bufs.iter().map(|b| [vk::DescriptorBufferInfo::default().buffer(b.buf).range(vk::WHOLE_SIZE)]).collect();
        let writes: Vec<_> = infos
            .iter()
            .enumerate()
            .map(|(i, info)| {
                vk::WriteDescriptorSet::default().dst_set(k.sets[slot]).dst_binding(i as u32).descriptor_type(vk::DescriptorType::STORAGE_BUFFER).buffer_info(info)
            })
            .collect();
        unsafe { self.device.update_descriptor_sets(&writes, &[]) };
    }

    /// Work to hand to the GPU in one submission: copies and dispatches, run in the
    /// order they are added, each seeing the writes of those before it and of every
    /// submission before this one.
    pub fn batch(&self) -> Result<Batch<'_>> {
        let d = &self.device;
        unsafe {
            let cb = d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default().command_pool(self.pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1),
            )?[0];
            d.begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
            let qp = d.create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(2), None)?;
            d.cmd_reset_query_pool(cb, qp, 0, 2);
            d.cmd_write_timestamp(cb, vk::PipelineStageFlags::TOP_OF_PIPE, qp, 0);
            Ok(Batch { gpu: self, cb, qp })
        }
    }

    /// Whether `f` has run to its end, waiting up to `timeout` for it.
    pub fn wait(&self, f: &Flight, timeout: std::time::Duration) -> Result<bool> {
        match unsafe { self.device.wait_for_fences(&[f.fence], true, timeout.as_nanos().min(u64::MAX as u128) as u64) } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Wait for `f` to run to its end: the GPU time it took (timestamps), in nanoseconds.
    pub fn finish(&self, f: Flight) -> Result<f64> {
        let d = &self.device;
        unsafe {
            let r = d.wait_for_fences(&[f.fence], true, u64::MAX);
            d.destroy_fence(f.fence, None);
            d.free_command_buffers(self.pool, &[f.cb]);
            let mut ts = [0u64; 2];
            let q = r.and_then(|()| d.get_query_pool_results(f.qp, 0, &mut ts, vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT));
            d.destroy_query_pool(f.qp, None);
            q?;
            Ok(ts[1].wrapping_sub(ts[0]) as f64 * self.ts_period)
        }
    }
}

/// How many sets of buffers a [`Kernel`] can have bound at once ([`Gpu::bind`]).
pub const SETS: usize = 2;

/// See [`Gpu::batch`].
pub struct Batch<'a> {
    gpu: &'a Gpu,
    cb: vk::CommandBuffer,
    qp: vk::QueryPool,
}

/// A submission on its way ([`Batch::submit`]), for [`Gpu::wait`] and [`Gpu::finish`].
pub struct Flight {
    cb: vk::CommandBuffer,
    fence: vk::Fence,
    qp: vk::QueryPool,
}

impl Batch<'_> {
    /// What the next step reads and writes is what the steps before it, and the
    /// submissions before this one, left.
    fn sync(&self) {
        let stages = vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::TRANSFER;
        let mb = [vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::TRANSFER_WRITE)];
        unsafe { self.gpu.device.cmd_pipeline_barrier(self.cb, stages, stages, vk::DependencyFlags::empty(), &mb, &[], &[]) };
    }

    /// Copy from `src` to `dst`: each of `regions` is (from, to, bytes).
    pub fn copy(&mut self, src: &Buffer, dst: &Buffer, regions: &[(usize, usize, usize)]) {
        let regions: Vec<_> = regions
            .iter()
            .filter(|r| r.2 > 0)
            .map(|&(from, to, size)| {
                assert!(from + size <= src.size && to + size <= dst.size);
                vk::BufferCopy::default().src_offset(from as u64).dst_offset(to as u64).size(size as u64)
            })
            .collect();
        if regions.is_empty() {
            return;
        }
        self.sync();
        unsafe { self.gpu.device.cmd_copy_buffer(self.cb, src.buf, dst.buf, &regions) };
    }

    /// Dispatches of `k` with the buffers of its set `slot` ([`Gpu::bind`]), in order.
    pub fn run(&mut self, k: &Kernel, slot: usize, dispatches: &[(Vec<u8>, [u32; 3])]) {
        let d = &self.gpu.device;
        unsafe {
            d.cmd_bind_pipeline(self.cb, vk::PipelineBindPoint::COMPUTE, k.pipeline);
            d.cmd_bind_descriptor_sets(self.cb, vk::PipelineBindPoint::COMPUTE, k.layout, 0, &[k.sets[slot]], &[]);
            for (push, groups) in dispatches {
                assert!(push.len() as u32 <= k.push.max(4));
                self.sync();
                if !push.is_empty() {
                    d.cmd_push_constants(self.cb, k.layout, vk::ShaderStageFlags::COMPUTE, 0, push);
                }
                d.cmd_dispatch(self.cb, groups[0], groups[1], groups[2]);
            }
        }
    }

    /// Hand it to the GPU, behind whatever is on its way there.
    pub fn submit(self) -> Result<Flight> {
        let d = &self.gpu.device;
        unsafe {
            d.cmd_write_timestamp(self.cb, vk::PipelineStageFlags::BOTTOM_OF_PIPE, self.qp, 1);
            d.end_command_buffer(self.cb)?;
            let fence = d.create_fence(&vk::FenceCreateInfo::default(), None)?;
            let cbs = [self.cb];
            d.queue_submit(self.gpu.queue, &[vk::SubmitInfo::default().command_buffers(&cbs)], fence)?;
            Ok(Flight { cb: self.cb, fence, qp: self.qp })
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

pub struct Buffer {
    device: ash::Device,
    buf: vk::Buffer,
    memory: vk::DeviceMemory,
    ptr: *mut u8,
    pub size: usize,
}

impl Buffer {
    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.size) }
    }
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.size) }
    }
    pub fn write(&mut self, at: usize, data: &[u8]) {
        self.bytes_mut()[at..at + data.len()].copy_from_slice(data);
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            self.device.unmap_memory(self.memory);
            self.device.destroy_buffer(self.buf, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

pub struct Kernel {
    device: ash::Device,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    dsl: vk::DescriptorSetLayout,
    dpool: vk::DescriptorPool,
    sets: [vk::DescriptorSet; SETS],
    nbuf: u32,
    push: u32,
}

impl Drop for Kernel {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.dpool, None);
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device.destroy_descriptor_set_layout(self.dsl, None);
        }
    }
}
