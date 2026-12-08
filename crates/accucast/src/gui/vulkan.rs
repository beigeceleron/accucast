//! The present thread: the newest field into the window, through Vulkan.
//!
//! It has its own instance and device, never the renderer's (whose one queue the
//! emulation thread uses unsynchronised). The device is the renderer's choice of GPU
//! where that one can present to the window (`ACCUCAST_VK_DEVICE`, else discrete, then
//! integrated, then any); `ACCUCAST_PRESENT_DEVICE` (a substring of its name) picks
//! another.
//!
//! Each new field is converted to RGBA in a staging buffer, copied into an image of its
//! size (made again when the video mode changes it), then blitted into the swapchain's
//! image: 4:3, centred, the rest black; nearest-neighbour at whole multiples, bilinear
//! otherwise. FIFO presentation. It presents when a field arrives or the window needs
//! it, and otherwise sleeps.
//!
//! While the menu shows, its triangles ([`Overlay`], from the main thread) are drawn over
//! the picture in a render pass of their own ([`Painter`]: one pipeline, the font as the
//! one texture). The painter is made the first time the menu shows; while it is hidden the
//! frame is recorded exactly as without one.

use super::ui::{Atlas, Overlay};
use crate::present::{Latest, frame_hash};
use anyhow::{Context, Result, anyhow, bail};
use ash::vk;
use std::ffi::{CStr, CString};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// The Vulkan instance the window's surface belongs to, made on the main thread (SDL
/// makes the surface there) and used by the present thread.
pub struct Instance {
    _entry: ash::Entry,
    pub instance: ash::Instance,
    surface: ash::khr::surface::Instance,
}

impl Instance {
    /// An instance with the extensions SDL needs for the window's surface.
    pub fn new(extensions: &[String]) -> Result<Self> {
        let entry = unsafe { ash::Entry::load() }.context("loading libvulkan")?;
        let mut names: Vec<CString> = extensions.iter().map(|e| CString::new(e.as_str())).collect::<Result<_, _>>()?;
        let available = unsafe { entry.enumerate_instance_extension_properties(None)? };
        let portability = available.iter().any(|e| e.extension_name_as_c_str() == Ok(ash::khr::portability_enumeration::NAME));
        if portability {
            names.push(ash::khr::portability_enumeration::NAME.to_owned());
        }
        let ptrs: Vec<_> = names.iter().map(|n| n.as_ptr()).collect();
        let app = vk::ApplicationInfo::default().application_name(c"accucast").api_version(vk::API_VERSION_1_1);
        let mut ci = vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&ptrs);
        if portability {
            ci = ci.flags(vk::InstanceCreateFlags::ENUMERATE_PORTABILITY_KHR);
        }
        let instance = unsafe { entry.create_instance(&ci, None) }.context("making the window's Vulkan instance")?;
        let surface = ash::khr::surface::Instance::new(&entry, &instance);
        Ok(Self { _entry: entry, instance, surface })
    }

    /// # Safety
    /// Once nothing uses `surface` (the present thread has ended).
    pub unsafe fn destroy_surface(&self, surface: vk::SurfaceKHR) {
        unsafe { self.surface.destroy_surface(surface, None) };
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { self.instance.destroy_instance(None) };
    }
}

/// What the main thread tells the present thread.
#[derive(Default)]
pub struct Shared {
    /// The window's size in pixels, width in the high half.
    size: AtomicU64,
    /// Draw again even without a new field.
    pub redraw: AtomicBool,
    pub stop: AtomicBool,
    /// The menu to draw over the picture; `None` while it is hidden.
    pub overlay: Mutex<Option<Arc<Overlay>>>,
    /// The menu's font, given before the first overlay.
    pub atlas: OnceLock<Atlas>,
}

impl Shared {
    pub fn set_size(&self, (w, h): (u32, u32)) {
        self.size.store((w as u64) << 32 | h as u64, Ordering::Relaxed);
    }

    fn size(&self) -> (u32, u32) {
        let s = self.size.load(Ordering::Relaxed);
        ((s >> 32) as u32, s as u32)
    }
}

/// The present thread's device.
struct Device {
    pdev: vk::PhysicalDevice,
    device: ash::Device,
    swapchain_fn: ash::khr::swapchain::Device,
    queue: vk::Queue,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    acquired: vk::Semaphore,
    mem: vk::PhysicalDeviceMemoryProperties,
}

/// The swapchain and a "drawn" semaphore for each of its images.
struct Swapchain {
    handle: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    drawn: Vec<vk::Semaphore>,
    extent: vk::Extent2D,
    /// The window's size it was made for (the surface may differ from it while resizing).
    made_for: (u32, u32),
    /// The images can be rendered to (the menu can be drawn).
    drawable: bool,
    /// The images as the menu's render targets, made when the menu is first drawn on them.
    targets: Vec<(vk::ImageView, vk::Framebuffer)>,
}

/// The field's picture on the device: the image blitted from, and the buffer it is
/// copied in through.
struct Picture {
    width: u32,
    height: u32,
    image: vk::Image,
    image_mem: vk::DeviceMemory,
    staging: vk::Buffer,
    staging_mem: vk::DeviceMemory,
    map: *mut u8,
    /// The image holds a field (it is in `TRANSFER_SRC_OPTIMAL`).
    filled: bool,
}

/// Show the fields `latest` gets in the window behind `surface` until `shared.stop`.
pub fn present(vk: &Instance, surface: vk::SurfaceKHR, mut latest: Latest, shared: &Shared, log: Option<&Path>) -> Result<()> {
    let d = Device::new(vk, surface)?;
    let r = run(vk, &d, surface, &mut latest, shared, log);
    unsafe { d.device.device_wait_idle()? };
    r
}

fn run(vk: &Instance, d: &Device, surface: vk::SurfaceKHR, latest: &mut Latest, shared: &Shared, log: Option<&Path>) -> Result<()> {
    let format = d.choose_format(vk, surface)?;
    let mut presented = match log {
        Some(dir) => Some(std::io::BufWriter::new(std::fs::File::create(dir.join("presented.txt"))?)),
        None => None,
    };
    let mut chain: Option<Swapchain> = None;
    let mut picture: Option<Picture> = None;
    let mut painter: Option<Painter> = None;
    // A field taken and not yet uploaded.
    let mut fresh = false;
    let mut draw = true;
    let result = loop {
        if shared.stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        if latest.take().is_some() {
            fresh = true;
            draw = true;
        }
        if shared.redraw.swap(false, Ordering::Relaxed) {
            draw = true;
        }
        let want = shared.size();
        if chain.as_ref().is_none_or(|c| c.made_for != want) && want.0 > 0 && want.1 > 0 {
            match d.swapchain(vk, surface, format, want, chain.take()) {
                Ok(c) => chain = Some(c),
                Err(e) => break Err(e),
            }
            draw = true;
        }
        let Some(c) = chain.as_mut().filter(|c| c.extent.width > 0 && c.extent.height > 0) else {
            latest.wait(Duration::from_millis(100));
            continue;
        };
        if !draw {
            latest.wait(Duration::from_millis(100));
            continue;
        }
        unsafe { d.device.wait_for_fences(&[d.fence], true, u64::MAX)? };
        let mut upload = false;
        if fresh {
            let s = latest.current();
            let (w, h) = (s.frame.width as u32, s.frame.height as u32);
            if w > 0 && h > 0 {
                if picture.as_ref().is_none_or(|p| (p.width, p.height) != (w, h)) {
                    unsafe { d.device.device_wait_idle()? };
                    if let Some(p) = picture.take() {
                        d.free(p);
                    }
                    picture = Some(d.picture(w, h)?);
                }
                let p = picture.as_mut().unwrap();
                let rgba = unsafe { std::slice::from_raw_parts_mut(p.map, (w * h * 4) as usize) };
                for (o, i) in rgba.chunks_exact_mut(4).zip(s.frame.rgb.chunks_exact(3)) {
                    o.copy_from_slice(&[i[0], i[1], i[2], 0xFF]);
                }
                upload = true;
                if let Some(out) = &mut presented {
                    writeln!(out, "{} {} {w}x{h} {:016x}", s.field, s.cycle, frame_hash(&s.frame))?;
                }
            }
        }
        let index = match unsafe { d.swapchain_fn.acquire_next_image(c.handle, u64::MAX, d.acquired, vk::Fence::null()) } {
            Ok((i, _)) => i,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                let old = chain.take();
                chain = Some(d.swapchain(vk, surface, format, shared.size(), old)?);
                continue;
            }
            Err(e) => break Err(anyhow!("acquiring a swapchain image: {e}")),
        };
        unsafe { d.device.reset_fences(&[d.fence])? };
        // The menu, if it shows: its painter and the image's target made if need be, and
        // its triangles written for the GPU (the fence above says it has done with the last).
        let overlay = shared.overlay.lock().unwrap().clone();
        let menu = match (&overlay, shared.atlas.get()) {
            (Some(o), Some(atlas)) if !o.draws.is_empty() && c.drawable => {
                if painter.is_none() {
                    painter = Some(Painter::new(d, format.format, atlas)?);
                }
                let p = painter.as_mut().unwrap();
                if c.targets.is_empty() {
                    c.targets = d.targets(c, format.format, p.pass)?;
                }
                p.upload(d, o)?;
                Some((&*p, &**o, c.targets[index as usize].1))
            }
            _ => None,
        };
        d.record(c, index, picture.as_mut(), upload, menu)?;
        let c = chain.as_ref().unwrap();
        fresh = false;
        draw = false;
        let wait = [d.acquired];
        let stages = [vk::PipelineStageFlags::TRANSFER];
        let cmds = [d.cmd];
        let signal = [c.drawn[index as usize]];
        let submit = vk::SubmitInfo::default().wait_semaphores(&wait).wait_dst_stage_mask(&stages).command_buffers(&cmds).signal_semaphores(&signal);
        unsafe { d.device.queue_submit(d.queue, &[submit], d.fence)? };
        let chains = [c.handle];
        let indices = [index];
        let info = vk::PresentInfoKHR::default().wait_semaphores(&signal).swapchains(&chains).image_indices(&indices);
        match unsafe { d.swapchain_fn.queue_present(d.queue, &info) } {
            Ok(false) => {}
            // Suboptimal or out of date: made again at the window's size next time round.
            Ok(true) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                let old = chain.take();
                chain = Some(d.swapchain(vk, surface, format, shared.size(), old)?);
                draw = true;
            }
            Err(e) => break Err(anyhow!("presenting: {e}")),
        }
    };
    unsafe { d.device.device_wait_idle()? };
    if let (Some(dir), Some(p)) = (log, &picture)
        && p.filled
    {
        // The last field uploaded, from the staging buffer: what the window shows.
        let rgba = unsafe { std::slice::from_raw_parts(p.map, (p.width * p.height * 4) as usize) };
        let mut ppm = format!("P6\n{} {}\n255\n", p.width, p.height).into_bytes();
        ppm.extend(rgba.chunks_exact(4).flat_map(|px| [px[0], px[1], px[2]]));
        std::fs::write(dir.join("last.ppm"), ppm)?;
    }
    if let Some(out) = &mut presented {
        out.flush()?;
    }
    if let Some(p) = picture {
        d.free(p);
    }
    if let Some(c) = chain {
        d.free_swapchain(c);
    }
    if let Some(p) = painter {
        p.free(d);
    }
    result
}

impl Device {
    fn new(vk: &Instance, surface: vk::SurfaceKHR) -> Result<Self> {
        let i = &vk.instance;
        let want = std::env::var("ACCUCAST_PRESENT_DEVICE").ok().or_else(|| std::env::var("ACCUCAST_VK_DEVICE").ok());
        let mut best: Option<(u32, vk::PhysicalDevice, String, u32)> = None;
        let mut refused = Vec::new();
        for pd in unsafe { i.enumerate_physical_devices()? } {
            let p = unsafe { i.get_physical_device_properties(pd) };
            let name = unsafe { CStr::from_ptr(p.device_name.as_ptr()) }.to_string_lossy().into_owned();
            let has_swapchain = unsafe { i.enumerate_device_extension_properties(pd)? }
                .iter()
                .any(|e| e.extension_name_as_c_str() == Ok(ash::khr::swapchain::NAME));
            let family = unsafe { i.get_physical_device_queue_family_properties(pd) }.iter().enumerate().position(|(f, q)| {
                q.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                    && unsafe { vk.surface.get_physical_device_surface_support(pd, f as u32, surface) }.unwrap_or(false)
            });
            let Some(family) = family.filter(|_| has_swapchain) else {
                refused.push(name);
                continue;
            };
            let rank = match p.device_type {
                vk::PhysicalDeviceType::DISCRETE_GPU => 1,
                vk::PhysicalDeviceType::INTEGRATED_GPU => 2,
                _ => 3,
            };
            let rank = match &want {
                Some(w) if name.to_lowercase().contains(&w.to_lowercase()) => 0,
                _ => rank,
            };
            if best.as_ref().is_none_or(|b| rank < b.0) {
                best = Some((rank, pd, name, family as u32));
            }
        }
        let Some((_, pdev, name, family)) = best else {
            bail!("no Vulkan device can present to this window (tried {refused:?})");
        };
        eprintln!("window: presenting on {name}{}", if refused.is_empty() { String::new() } else { format!(" ({refused:?} cannot present here)") });
        let prio = [1.0];
        let qci = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&prio)];
        let exts = [ash::khr::swapchain::NAME.as_ptr()];
        let device = unsafe { i.create_device(pdev, &vk::DeviceCreateInfo::default().queue_create_infos(&qci).enabled_extension_names(&exts), None)? };
        let queue = unsafe { device.get_device_queue(family, 0) };
        let pool = unsafe {
            device.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None)?
        };
        let cmd = unsafe { device.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1))?[0] };
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED), None)? };
        let acquired = unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)? };
        let swapchain_fn = ash::khr::swapchain::Device::new(i, &device);
        let mem = unsafe { i.get_physical_device_memory_properties(pdev) };
        Ok(Self { pdev, device, swapchain_fn, queue, pool, cmd, fence, acquired, mem })
    }

    /// An 8-bit UNORM format the surface offers that can be blitted into (UNORM: the
    /// field's bytes are already what the screen shows, nothing to encode).
    fn choose_format(&self, vk: &Instance, surface: vk::SurfaceKHR) -> Result<vk::SurfaceFormatKHR> {
        let formats = unsafe { vk.surface.get_physical_device_surface_formats(self.pdev, surface)? };
        let blit = |f: vk::Format| unsafe { vk.instance.get_physical_device_format_properties(self.pdev, f) }.optimal_tiling_features.contains(vk::FormatFeatureFlags::BLIT_DST);
        [vk::Format::B8G8R8A8_UNORM, vk::Format::R8G8B8A8_UNORM, vk::Format::A8B8G8R8_UNORM_PACK32]
            .iter()
            .find_map(|&want| formats.iter().find(|f| f.format == want && blit(f.format)).copied())
            .with_context(|| format!("the window offers no 8-bit UNORM format to blit into: {formats:?}"))
    }

    fn swapchain(&self, vk: &Instance, surface: vk::SurfaceKHR, format: vk::SurfaceFormatKHR, size: (u32, u32), old: Option<Swapchain>) -> Result<Swapchain> {
        unsafe { self.device.device_wait_idle()? };
        let caps = unsafe { vk.surface.get_physical_device_surface_capabilities(self.pdev, surface)? };
        if !caps.supported_usage_flags.contains(vk::ImageUsageFlags::TRANSFER_DST) {
            bail!("the window's images cannot be copied into");
        }
        let extent = if caps.current_extent.width != u32::MAX {
            caps.current_extent
        } else {
            vk::Extent2D {
                width: size.0.clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                height: size.1.clamp(caps.min_image_extent.height, caps.max_image_extent.height),
            }
        };
        let old_handle = old.as_ref().map_or(vk::SwapchainKHR::null(), |c| c.handle);
        if extent.width == 0 || extent.height == 0 {
            // Minimised: nothing to show until it has a size again.
            if let Some(o) = old {
                self.free_swapchain(o);
            }
            return Ok(Swapchain { handle: vk::SwapchainKHR::null(), images: Vec::new(), drawn: Vec::new(), extent, made_for: size, drawable: false, targets: Vec::new() });
        }
        let count = if caps.max_image_count == 0 { caps.min_image_count + 1 } else { (caps.min_image_count + 1).min(caps.max_image_count) };
        let alpha = [vk::CompositeAlphaFlagsKHR::OPAQUE, vk::CompositeAlphaFlagsKHR::INHERIT, vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED, vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED]
            .into_iter()
            .find(|&a| caps.supported_composite_alpha.contains(a))
            .unwrap_or(vk::CompositeAlphaFlagsKHR::OPAQUE);
        let ci = vk::SwapchainCreateInfoKHR::default()
            .surface(surface)
            .min_image_count(count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            // A render target too, for the menu, where the surface allows it.
            .image_usage(vk::ImageUsageFlags::TRANSFER_DST | (caps.supported_usage_flags & vk::ImageUsageFlags::COLOR_ATTACHMENT))
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(caps.current_transform)
            .composite_alpha(alpha)
            .present_mode(vk::PresentModeKHR::FIFO)
            .clipped(true)
            .old_swapchain(old_handle);
        let handle = unsafe { self.swapchain_fn.create_swapchain(&ci, None) }.context("making the swapchain")?;
        if let Some(o) = old {
            self.free_swapchain(o);
        }
        let images = unsafe { self.swapchain_fn.get_swapchain_images(handle)? };
        let drawn = images.iter().map(|_| unsafe { self.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }).collect::<Result<_, _>>()?;
        let drawable = caps.supported_usage_flags.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT);
        Ok(Swapchain { handle, images, drawn, extent, made_for: size, drawable, targets: Vec::new() })
    }

    /// A view and a framebuffer of `pass` for each of the swapchain's images.
    fn targets(&self, c: &Swapchain, format: vk::Format, pass: vk::RenderPass) -> Result<Vec<(vk::ImageView, vk::Framebuffer)>> {
        c.images
            .iter()
            .map(|&image| unsafe {
                let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
                let view = self.device.create_image_view(&vk::ImageViewCreateInfo::default().image(image).view_type(vk::ImageViewType::TYPE_2D).format(format).subresource_range(range), None)?;
                let views = [view];
                let fb = self.device.create_framebuffer(&vk::FramebufferCreateInfo::default().render_pass(pass).attachments(&views).width(c.extent.width).height(c.extent.height).layers(1), None)?;
                Ok((view, fb))
            })
            .collect()
    }

    fn free_swapchain(&self, c: Swapchain) {
        unsafe {
            for (view, fb) in c.targets {
                self.device.destroy_framebuffer(fb, None);
                self.device.destroy_image_view(view, None);
            }
            for s in c.drawn {
                self.device.destroy_semaphore(s, None);
            }
            if c.handle != vk::SwapchainKHR::null() {
                self.swapchain_fn.destroy_swapchain(c.handle, None);
            }
        }
    }

    fn memory(&self, req: vk::MemoryRequirements, flags: vk::MemoryPropertyFlags) -> Result<vk::DeviceMemory> {
        let t = (0..self.mem.memory_type_count)
            .find(|&t| req.memory_type_bits & (1 << t) != 0 && self.mem.memory_types[t as usize].property_flags.contains(flags))
            .with_context(|| format!("no memory type {flags:?}"))?;
        Ok(unsafe { self.device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(t), None)? })
    }

    /// An image for `width` x `height` fields and the staging buffer that fills it.
    fn picture(&self, width: u32, height: u32) -> Result<Picture> {
        let d = &self.device;
        let ici = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .extent(vk::Extent3D { width, height, depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC);
        let image = unsafe { d.create_image(&ici, None)? };
        let image_mem = self.memory(unsafe { d.get_image_memory_requirements(image) }, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
        unsafe { d.bind_image_memory(image, image_mem, 0)? };
        let size = (width * height * 4) as u64;
        let staging = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(vk::BufferUsageFlags::TRANSFER_SRC), None)? };
        let staging_mem = self.memory(unsafe { d.get_buffer_memory_requirements(staging) }, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT)?;
        unsafe { d.bind_buffer_memory(staging, staging_mem, 0)? };
        let map = unsafe { d.map_memory(staging_mem, 0, size, vk::MemoryMapFlags::empty())? } as *mut u8;
        Ok(Picture { width, height, image, image_mem, staging, staging_mem, map, filled: false })
    }

    fn free(&self, p: Picture) {
        unsafe {
            self.device.unmap_memory(p.staging_mem);
            self.device.destroy_buffer(p.staging, None);
            self.device.free_memory(p.staging_mem, None);
            self.device.destroy_image(p.image, None);
            self.device.free_memory(p.image_mem, None);
        }
    }

    /// The commands for one presentation: the new field's upload if there is one, then
    /// the swapchain image cleared and the picture blitted into its 4:3 box, then the menu
    /// over it if it shows (its painter, triangles and the image's framebuffer).
    fn record(&self, c: &Swapchain, index: u32, picture: Option<&mut Picture>, upload: bool, menu: Option<(&Painter, &Overlay, vk::Framebuffer)>) -> Result<()> {
        let d = &self.device;
        let cmd = self.cmd;
        let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
        let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
        let barrier = |image, from, to, src_access, dst_access| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(range)
                .old_layout(from)
                .new_layout(to)
                .src_access_mask(src_access)
                .dst_access_mask(dst_access)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        };
        let transfer = vk::PipelineStageFlags::TRANSFER;
        let target = c.images[index as usize];
        unsafe {
            d.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
            d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
            let mut source = None;
            if let Some(p) = picture {
                if upload {
                    let to_dst = barrier(p.image, vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::AccessFlags::TRANSFER_READ, vk::AccessFlags::TRANSFER_WRITE);
                    d.cmd_pipeline_barrier(cmd, transfer, transfer, vk::DependencyFlags::empty(), &[], &[], &[to_dst]);
                    let region = vk::BufferImageCopy::default().image_subresource(layers).image_extent(vk::Extent3D { width: p.width, height: p.height, depth: 1 });
                    d.cmd_copy_buffer_to_image(cmd, p.staging, p.image, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[region]);
                    let to_src = barrier(p.image, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::TRANSFER_READ);
                    d.cmd_pipeline_barrier(cmd, transfer, transfer, vk::DependencyFlags::empty(), &[], &[], &[to_src]);
                    p.filled = true;
                }
                if p.filled {
                    source = Some(&*p);
                }
            }
            let to_dst = barrier(target, vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::AccessFlags::empty(), vk::AccessFlags::TRANSFER_WRITE);
            d.cmd_pipeline_barrier(cmd, transfer, transfer, vk::DependencyFlags::empty(), &[], &[], &[to_dst]);
            let black = vk::ClearColorValue { float32: [0.0, 0.0, 0.0, 1.0] };
            d.cmd_clear_color_image(cmd, target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &black, &[range]);
            if let Some(p) = source {
                let cleared = barrier(target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::TRANSFER_WRITE);
                d.cmd_pipeline_barrier(cmd, transfer, transfer, vk::DependencyFlags::empty(), &[], &[], &[cleared]);
                let (x, y, w, h) = letterbox(c.extent.width, c.extent.height);
                let whole = (w % p.width == 0) && (h % p.height == 0);
                let blit = vk::ImageBlit::default()
                    .src_subresource(layers)
                    .src_offsets([vk::Offset3D::default(), vk::Offset3D { x: p.width as i32, y: p.height as i32, z: 1 }])
                    .dst_subresource(layers)
                    .dst_offsets([vk::Offset3D { x: x as i32, y: y as i32, z: 0 }, vk::Offset3D { x: (x + w) as i32, y: (y + h) as i32, z: 1 }]);
                let filter = if whole { vk::Filter::NEAREST } else { vk::Filter::LINEAR };
                d.cmd_blit_image(cmd, p.image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[blit], filter);
            }
            if let Some((painter, overlay, fb)) = menu {
                // The render pass leaves the image ready to present.
                let color = vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE;
                let to_color = barrier(target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL, vk::AccessFlags::TRANSFER_WRITE, color);
                d.cmd_pipeline_barrier(cmd, transfer, vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT, vk::DependencyFlags::empty(), &[], &[], &[to_color]);
                painter.draw(d, cmd, fb, c.extent, overlay);
            } else {
                let to_present = barrier(target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::PRESENT_SRC_KHR, vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::empty());
                d.cmd_pipeline_barrier(cmd, transfer, vk::PipelineStageFlags::BOTTOM_OF_PIPE, vk::DependencyFlags::empty(), &[], &[], &[to_present]);
            }
            d.end_command_buffer(cmd)?;
        }
        Ok(())
    }
}

/// Host-visible memory the menu's vertices or indices are written into, mapped.
struct Mapped {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    map: *mut u8,
    size: u64,
}

/// What draws the menu: a render pass that keeps the picture under it, the pipeline
/// (Dear ImGui's triangles, alpha-blended), the font as a texture, and the buffers the
/// triangles go through.
struct Painter {
    pass: vk::RenderPass,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    sampler: vk::Sampler,
    font: (vk::Image, vk::DeviceMemory, vk::ImageView),
    vertices: Option<Mapped>,
    indices: Option<Mapped>,
}

impl Painter {
    fn new(d: &Device, format: vk::Format, atlas: &Atlas) -> Result<Self> {
        let dev = &d.device;
        let attachment = [vk::AttachmentDescription::default()
            .format(format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
            .initial_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .final_layout(vk::ImageLayout::PRESENT_SRC_KHR)];
        let color = [vk::AttachmentReference::default().attachment(0).layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
        let subpass = [vk::SubpassDescription::default().pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS).color_attachments(&color)];
        let pass = unsafe { dev.create_render_pass(&vk::RenderPassCreateInfo::default().attachments(&attachment).subpasses(&subpass), None)? };

        let binding = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let set_layout = unsafe { dev.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding), None)? };
        let push = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::VERTEX).size(16)];
        let set_layouts = [set_layout];
        let layout = unsafe { dev.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts).push_constant_ranges(&push), None)? };
        let pipeline = Self::pipeline(dev, pass, layout)?;

        let sizes = [vk::DescriptorPoolSize::default().ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).descriptor_count(1)];
        let pool = unsafe { dev.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes), None)? };
        let set = unsafe { dev.allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(pool).set_layouts(&set_layouts))?[0] };
        let sampler = unsafe {
            dev.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?
        };
        let font = Self::font(d, atlas)?;
        let info = [vk::DescriptorImageInfo::default().sampler(sampler).image_view(font.2).image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let write = vk::WriteDescriptorSet::default().dst_set(set).dst_binding(0).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).image_info(&info);
        unsafe { dev.update_descriptor_sets(&[write], &[]) };
        Ok(Self { pass, set_layout, layout, pipeline, pool, set, sampler, font, vertices: None, indices: None })
    }

    fn pipeline(dev: &ash::Device, pass: vk::RenderPass, layout: vk::PipelineLayout) -> Result<vk::Pipeline> {
        let module = |spv: &[u8]| -> Result<vk::ShaderModule> {
            let code = ash::util::read_spv(&mut std::io::Cursor::new(spv))?;
            Ok(unsafe { dev.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)? })
        };
        let vert = module(include_bytes!(concat!(env!("OUT_DIR"), "/overlay.vert.spv")))?;
        let frag = module(include_bytes!(concat!(env!("OUT_DIR"), "/overlay.frag.spv")))?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(vert).name(c"main"),
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(frag).name(c"main"),
        ];
        // Dear ImGui's vertex: position and texture coordinate as two floats each, then RGBA8.
        let bindings = [vk::VertexInputBindingDescription::default().stride(std::mem::size_of::<imgui::DrawVert>() as u32).input_rate(vk::VertexInputRate::VERTEX)];
        let attributes = [
            vk::VertexInputAttributeDescription::default().location(0).format(vk::Format::R32G32_SFLOAT).offset(0),
            vk::VertexInputAttributeDescription::default().location(1).format(vk::Format::R32G32_SFLOAT).offset(8),
            vk::VertexInputAttributeDescription::default().location(2).format(vk::Format::R8G8B8A8_UNORM).offset(16),
        ];
        let input = vk::PipelineVertexInputStateCreateInfo::default().vertex_binding_descriptions(&bindings).vertex_attribute_descriptions(&attributes);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).cull_mode(vk::CullModeFlags::NONE).line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blending = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend);
        let dynamic = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic);
        let ci = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .color_blend_state(&blending)
            .dynamic_state(&dynamic)
            .layout(layout)
            .render_pass(pass);
        let pipeline = unsafe { dev.create_graphics_pipelines(vk::PipelineCache::null(), &[ci], None) }.map_err(|(_, e)| anyhow!("making the menu's pipeline: {e}"))?[0];
        unsafe {
            dev.destroy_shader_module(vert, None);
            dev.destroy_shader_module(frag, None);
        }
        Ok(pipeline)
    }

    /// The font's texture, uploaded and waited for (once, when the menu first shows).
    fn font(d: &Device, atlas: &Atlas) -> Result<(vk::Image, vk::DeviceMemory, vk::ImageView)> {
        let dev = &d.device;
        let (width, height) = (atlas.width, atlas.height);
        let ici = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .extent(vk::Extent3D { width, height, depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED);
        let image = unsafe { dev.create_image(&ici, None)? };
        let memory = d.memory(unsafe { dev.get_image_memory_requirements(image) }, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
        unsafe { dev.bind_image_memory(image, memory, 0)? };
        let staging = d.mapped(atlas.rgba.len() as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
        unsafe { std::ptr::copy_nonoverlapping(atlas.rgba.as_ptr(), staging.map, atlas.rgba.len()) };
        let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
        let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
        let cmd = unsafe { dev.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(d.pool).command_buffer_count(1))?[0] };
        unsafe {
            dev.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
            let to_dst = vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(range)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED);
            dev.cmd_pipeline_barrier(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &[to_dst]);
            let region = vk::BufferImageCopy::default().image_subresource(layers).image_extent(vk::Extent3D { width, height, depth: 1 });
            dev.cmd_copy_buffer_to_image(cmd, staging.buffer, image, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[region]);
            let to_read = to_dst
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ);
            dev.cmd_pipeline_barrier(cmd, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::FRAGMENT_SHADER, vk::DependencyFlags::empty(), &[], &[], &[to_read]);
            dev.end_command_buffer(cmd)?;
            let cmds = [cmd];
            dev.queue_submit(d.queue, &[vk::SubmitInfo::default().command_buffers(&cmds)], vk::Fence::null())?;
            dev.queue_wait_idle(d.queue)?;
            dev.free_command_buffers(d.pool, &cmds);
        }
        d.free_mapped(staging);
        let view = unsafe { dev.create_image_view(&vk::ImageViewCreateInfo::default().image(image).view_type(vk::ImageViewType::TYPE_2D).format(vk::Format::R8G8B8A8_UNORM).subresource_range(range), None)? };
        Ok((image, memory, view))
    }

    /// Write the overlay's vertices and indices for the GPU, making the buffers larger if
    /// they must be. Only once the GPU has done with the last frame's.
    fn upload(&mut self, d: &Device, o: &Overlay) -> Result<()> {
        fn write<T: Copy>(d: &Device, buf: &mut Option<Mapped>, data: &[T], usage: vk::BufferUsageFlags) -> Result<()> {
            let bytes = std::mem::size_of_val(data) as u64;
            if buf.as_ref().is_none_or(|b| b.size < bytes) {
                if let Some(b) = buf.take() {
                    d.free_mapped(b);
                }
                *buf = Some(d.mapped(bytes.next_power_of_two().max(1 << 16), usage)?);
            }
            let b = buf.as_ref().unwrap();
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr() as *const u8, b.map, bytes as usize) };
            Ok(())
        }
        write(d, &mut self.vertices, &o.vertices, vk::BufferUsageFlags::VERTEX_BUFFER)?;
        write(d, &mut self.indices, &o.indices, vk::BufferUsageFlags::INDEX_BUFFER)
    }

    /// The menu's render pass on `fb` (the image in `COLOR_ATTACHMENT_OPTIMAL`, left in
    /// `PRESENT_SRC_KHR`), from the buffers [`Painter::upload`] wrote.
    fn draw(&self, d: &ash::Device, cmd: vk::CommandBuffer, fb: vk::Framebuffer, extent: vk::Extent2D, o: &Overlay) {
        let (Some(v), Some(i)) = (&self.vertices, &self.indices) else { return };
        let area = vk::Rect2D { offset: vk::Offset2D::default(), extent };
        // Points to pixels: the window's points cover the whole image.
        let (sx, sy) = (extent.width as f32 / o.size[0].max(1.0), extent.height as f32 / o.size[1].max(1.0));
        let map: [f32; 4] = [2.0 / o.size[0].max(1.0), 2.0 / o.size[1].max(1.0), -1.0, -1.0];
        let map: Vec<u8> = map.iter().flat_map(|f| f.to_ne_bytes()).collect();
        unsafe {
            d.cmd_begin_render_pass(cmd, &vk::RenderPassBeginInfo::default().render_pass(self.pass).framebuffer(fb).render_area(area), vk::SubpassContents::INLINE);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            d.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, self.layout, 0, &[self.set], &[]);
            d.cmd_bind_vertex_buffers(cmd, 0, &[v.buffer], &[0]);
            d.cmd_bind_index_buffer(cmd, i.buffer, 0, vk::IndexType::UINT16);
            d.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: extent.width as f32, height: extent.height as f32, min_depth: 0.0, max_depth: 1.0 }]);
            d.cmd_push_constants(cmd, self.layout, vk::ShaderStageFlags::VERTEX, 0, &map);
            for draw in &o.draws {
                let [l, t, r, b] = draw.clip;
                let x0 = (l * sx).clamp(0.0, extent.width as f32) as i32;
                let y0 = (t * sy).clamp(0.0, extent.height as f32) as i32;
                let x1 = (r * sx).clamp(0.0, extent.width as f32) as i32;
                let y1 = (b * sy).clamp(0.0, extent.height as f32) as i32;
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let scissor = vk::Rect2D { offset: vk::Offset2D { x: x0, y: y0 }, extent: vk::Extent2D { width: (x1 - x0) as u32, height: (y1 - y0) as u32 } };
                d.cmd_set_scissor(cmd, 0, &[scissor]);
                d.cmd_draw_indexed(cmd, draw.count, 1, draw.first, draw.base, 0);
            }
            d.cmd_end_render_pass(cmd);
        }
    }

    fn free(self, d: &Device) {
        let dev = &d.device;
        unsafe {
            for m in [self.vertices, self.indices].into_iter().flatten() {
                d.free_mapped(m);
            }
            dev.destroy_image_view(self.font.2, None);
            dev.destroy_image(self.font.0, None);
            dev.free_memory(self.font.1, None);
            dev.destroy_sampler(self.sampler, None);
            dev.destroy_descriptor_pool(self.pool, None);
            dev.destroy_pipeline(self.pipeline, None);
            dev.destroy_pipeline_layout(self.layout, None);
            dev.destroy_descriptor_set_layout(self.set_layout, None);
            dev.destroy_render_pass(self.pass, None);
        }
    }
}

impl Device {
    /// A buffer of `size` bytes in host-visible, coherent memory, mapped.
    fn mapped(&self, size: u64, usage: vk::BufferUsageFlags) -> Result<Mapped> {
        let d = &self.device;
        let buffer = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(usage), None)? };
        let memory = self.memory(unsafe { d.get_buffer_memory_requirements(buffer) }, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT)?;
        unsafe { d.bind_buffer_memory(buffer, memory, 0)? };
        let map = unsafe { d.map_memory(memory, 0, size, vk::MemoryMapFlags::empty())? } as *mut u8;
        Ok(Mapped { buffer, memory, map, size })
    }

    fn free_mapped(&self, m: Mapped) {
        unsafe {
            self.device.unmap_memory(m.memory);
            self.device.destroy_buffer(m.buffer, None);
            self.device.free_memory(m.memory, None);
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_semaphore(self.acquired, None);
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
        }
    }
}

/// The largest 4:3 box that fits a `width` x `height` window, centred: x, y, w, h.
pub fn letterbox(width: u32, height: u32) -> (u32, u32, u32, u32) {
    let (w, h) = if width as u64 * 3 > height as u64 * 4 { (height * 4 / 3, height) } else { (width, width * 3 / 4) };
    ((width - w) / 2, (height - h) / 2, w, h)
}

#[cfg(test)]
mod tests {
    use super::letterbox;

    #[test]
    fn four_by_three_centred() {
        assert_eq!(letterbox(640, 480), (0, 0, 640, 480));
        assert_eq!(letterbox(960, 720), (0, 0, 960, 720));
        assert_eq!(letterbox(1920, 1080), (240, 0, 1440, 1080));
        assert_eq!(letterbox(800, 900), (0, 150, 800, 600));
        assert_eq!(letterbox(1, 1), (0, 0, 1, 0));
    }
}
