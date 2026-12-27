//! Vulkan's start on Windows: as wgpu does it, but with two of the driver's answers going through here.
//!
//! - For each new size of the window it is asked twice which colors the window takes, and NVIDIA's driver needs 5 ms for
//!   that. The answer stays the same, so while an edge is dragged it is given from memory.
//! - Of the ways to show a picture without waiting for the screen, wgpu takes the one that can show parts of two. Where the
//!   driver has the other way too (the newest whole picture), the first is left out.
//!
//! On NVIDIA's cards the driver is not asked to keep in step with the screen (vsync). It would show the pictures past the
//! window's own, and a window that grows is then seen before the picture for its new size is there: a black strip along
//! the edge, as wide as the mouse is fast. Without vsync the pictures go through the window's own, and Windows keeps a new
//! size back until it is drawn. The app keeps in step itself then (see `pace`). It has to be so from the first picture on:
//! after one with vsync the driver stays on its other way. (Cards of other makers were not there to try, and stay as they were.)

use std::ffi::{CStr, c_char};
use std::sync::{Mutex, OnceLock};
use std::task::{Context, Poll, Waker};

use ash::vk;
use eframe::egui_wgpu::{self, wgpu};
use wgpu::hal::{api::Vulkan, vulkan};

const NVIDIA: u32 = 0x10DE;

/// The driver's own functions. (Kept to the end of the program, as is what they are taken from.)
static LOADER: OnceLock<ash::Entry> = OnceLock::new();
static FORMATS: OnceLock<vk::PFN_vkGetPhysicalDeviceSurfaceFormatsKHR> = OnceLock::new();
static MODES: OnceLock<vk::PFN_vkGetPhysicalDeviceSurfacePresentModesKHR> = OnceLock::new();

/// Which colors a window takes, as last asked.
struct Asked {
    card: vk::PhysicalDevice,
    window: vk::SurfaceKHR,
    formats: Vec<vk::SurfaceFormatKHR>,
}

static ASKED: Mutex<Option<Asked>> = Mutex::new(None);

/// Starts Vulkan with the card `setup` chooses: what eframe is to use, and how pictures are shown. An error where wgpu is
/// to start it by itself.
pub fn start(setup: &egui_wgpu::WgpuSetupCreateNew) -> Result<(egui_wgpu::WgpuSetupExisting, wgpu::PresentMode), String> {
    let flags = setup.instance_descriptor.flags;
    let (true, Some(choose)) = (flags.is_empty(), &setup.native_adapter_selector) else {
        return Err("set up for finding faults".into());
    };
    // SAFETY: the calls wgpu-hal's own start makes (`vulkan::Instance::init`), in its order. The functions come from Windows'
    // Vulkan library, which stays loaded.
    let (instance, windows) = unsafe {
        if LOADER.get().is_none() {
            let _ = LOADER.set(ash::Entry::load().map_err(|e| e.to_string())?);
        }
        let entry = ash::Entry::from_static_fn(ash::StaticFn { get_instance_proc_addr: function });
        let version = entry.try_enumerate_instance_version().map_err(|e| e.to_string())?.unwrap_or(vk::API_VERSION_1_0);
        let extensions = vulkan::Instance::desired_extensions(&entry, version, flags).map_err(|e| e.to_string())?;
        if !extensions.contains(&ash::khr::win32_surface::NAME) {
            return Err("no windows with this driver".into());
        }
        let app = vk::ApplicationInfo::default()
            .application_name(c"wgpu")
            .application_version(1)
            .engine_name(c"wgpu-hal")
            .engine_version(2)
            .api_version(if version < vk::API_VERSION_1_1 { vk::API_VERSION_1_0 } else { vk::API_VERSION_1_3 });
        let names: Vec<*const c_char> = extensions.iter().map(|e| e.as_ptr()).collect();
        let raw = entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&names), None).map_err(|e| e.to_string())?;
        let windows = ash::khr::win32_surface::Instance::new(&entry, &raw);
        let instance = vulkan::Instance::from_raw(entry, raw, version, 0, None, extensions, flags, false, None).map_err(|e| e.to_string())?;
        (wgpu::Instance::from_hal::<Vulkan>(instance), windows)
    };
    // (The window is not there yet, so the cards are asked whether they can show pictures in Windows' windows at all.)
    let mut adapters = instance.enumerate_adapters(wgpu::Backends::VULKAN);
    // SAFETY: a question about a card of this instance, which is there as long as its adapter.
    adapters.retain(|a| unsafe { a.as_hal::<Vulkan, _, _>(|a| a.is_some_and(|a| windows.get_physical_device_win32_presentation_support(a.raw_physical_device(), 0))) });
    let adapter = choose(&adapters, None)?;
    let (device, queue) = {
        let descriptor = (setup.device_descriptor)(&adapter);
        let asked = std::pin::pin!(adapter.request_device(&descriptor, None));
        // (wgpu makes it at once: there is nothing to wait for outside a browser.)
        match asked.poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(made) => made.map_err(|e| e.to_string())?,
            Poll::Pending => return Err("the card is not ready".into()),
        }
    };
    let show = if adapter.get_info().vendor == NVIDIA { wgpu::PresentMode::AutoNoVsync } else { wgpu::PresentMode::AutoVsync };
    Ok((egui_wgpu::WgpuSetupExisting { instance, adapter, device, queue }, show))
}

/// Hands out the driver's functions, two of them with ours in front.
unsafe extern "system" fn function(instance: vk::Instance, name: *const c_char) -> vk::PFN_vkVoidFunction {
    // SAFETY: the question as it came, passed on. What comes back is the function of that name, so of its type.
    unsafe {
        let found = LOADER.get()?.get_instance_proc_addr(instance, name)?;
        match CStr::from_ptr(name).to_bytes() {
            b"vkGetPhysicalDeviceSurfaceFormatsKHR" => {
                FORMATS.get_or_init(|| std::mem::transmute::<unsafe extern "system" fn(), vk::PFN_vkGetPhysicalDeviceSurfaceFormatsKHR>(found));
                std::mem::transmute::<vk::PFN_vkGetPhysicalDeviceSurfaceFormatsKHR, vk::PFN_vkVoidFunction>(formats)
            }
            b"vkGetPhysicalDeviceSurfacePresentModesKHR" => {
                MODES.get_or_init(|| std::mem::transmute::<unsafe extern "system" fn(), vk::PFN_vkGetPhysicalDeviceSurfacePresentModesKHR>(found));
                std::mem::transmute::<vk::PFN_vkGetPhysicalDeviceSurfacePresentModesKHR, vk::PFN_vkVoidFunction>(modes)
            }
            _ => Some(found),
        }
    }
}

/// Answers as Vulkan's lists are: how many there are (with nowhere to put them), or as many as there is room for.
unsafe fn answer<T: Copy>(list: &[T], count: *mut u32, out: *mut T) -> vk::Result {
    // SAFETY: the asker's place for the number, and for as many as it says there is room for.
    unsafe {
        if out.is_null() {
            *count = list.len() as u32;
            return vk::Result::SUCCESS;
        }
        let n = list.len().min(*count as usize);
        std::ptr::copy_nonoverlapping(list.as_ptr(), out, n);
        *count = n as u32;
        if n < list.len() { vk::Result::INCOMPLETE } else { vk::Result::SUCCESS }
    }
}

/// Which colors a window takes.
unsafe extern "system" fn formats(card: vk::PhysicalDevice, window: vk::SurfaceKHR, count: *mut u32, out: *mut vk::SurfaceFormatKHR) -> vk::Result {
    let Some(ask) = FORMATS.get() else { return vk::Result::ERROR_INITIALIZATION_FAILED };
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    let known = asked.as_ref().is_some_and(|a| a.card == card && a.window == window);
    // (How many there are is asked first, then for them. The driver is asked once for both.)
    if !known || (out.is_null() && !crate::pace::moving()) {
        let mut list = vec![vk::SurfaceFormatKHR::default(); 64];
        let mut n = list.len() as u32;
        // SAFETY: the driver's function, with room for as many as `n` says.
        let result = unsafe { ask(card, window, &mut n, list.as_mut_ptr()) };
        if result != vk::Result::SUCCESS {
            // (Not to be had, or more than that: as the driver says.)
            *asked = None;
            // SAFETY: the question as it came.
            return unsafe { ask(card, window, count, out) };
        }
        list.truncate(n as usize);
        *asked = Some(Asked { card, window, formats: list });
    }
    let list = asked.as_ref().map_or(&[][..], |a| &a.formats);
    // SAFETY: as the asker says.
    unsafe { answer(list, count, out) }
}

/// How the driver can show pictures.
unsafe extern "system" fn modes(card: vk::PhysicalDevice, window: vk::SurfaceKHR, count: *mut u32, out: *mut vk::PresentModeKHR) -> vk::Result {
    let Some(ask) = MODES.get() else { return vk::Result::ERROR_INITIALIZATION_FAILED };
    let mut list = [vk::PresentModeKHR::FIFO; 32];
    let mut n = list.len() as u32;
    // SAFETY: the driver's function, with room for as many as `n` says.
    let result = unsafe { ask(card, window, &mut n, list.as_mut_ptr()) };
    if result != vk::Result::SUCCESS {
        // SAFETY: the question as it came.
        return unsafe { ask(card, window, count, out) };
    }
    let mut list = list[..n as usize].to_vec();
    let newest = list.contains(&vk::PresentModeKHR::MAILBOX);
    list.retain(|m| !(newest && *m == vk::PresentModeKHR::IMMEDIATE));
    // SAFETY: as the asker says.
    unsafe { answer(&list, count, out) }
}
