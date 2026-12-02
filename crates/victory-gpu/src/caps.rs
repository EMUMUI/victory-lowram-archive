//! What the host's Direct3D 12 device can do, in one line.
//!
//! The memory plan (`notes/memory-theory.md`) chooses between zero-copy
//! heaps, tiled residency and plain copies from these answers, so they are
//! asked once, when the host device is made, and kept for the memory line
//! (`VICTORY_MEMSTAT=1`). `VICTORY_CAPS=1` also prints the line at info.
//!
//! Nothing here changes behaviour: it queries and formats.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;

/// The line, once the device exists.
static LINE: OnceLock<String> = OnceLock::new();

/// Whether the line is printed at info (`VICTORY_CAPS=1`).
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_CAPS").as_deref() == Ok("1"))
}

/// One feature query; false when the device does not answer, in which case
/// `out` is left as it was.
fn ask<T>(device: &ID3D12Device, feature: D3D12_FEATURE, out: &mut T) -> bool {
    // SAFETY: `out` is a plain structure of the size the query writes.
    unsafe {
        device
            .CheckFeatureSupport(feature, (out as *mut T).cast(), size_of::<T>() as u32)
            .is_ok()
    }
}

/// A number the device may not have answered.
fn number(known: bool, value: i32) -> String {
    if known { value.to_string() } else { "?".to_owned() }
}

/// A flag the device may not have answered.
fn flag(known: bool, value: bool) -> &'static str {
    if !known {
        "?"
    } else if value {
        "true"
    } else {
        "false"
    }
}

/// Asks the device what it can do, once.
pub(crate) fn probe(device: &ID3D12Device) {
    if LINE.get().is_some() {
        return;
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    let options_known = ask(device, D3D12_FEATURE_D3D12_OPTIONS, &mut options);
    let mut architecture = D3D12_FEATURE_DATA_ARCHITECTURE::default();
    let architecture_known = ask(device, D3D12_FEATURE_ARCHITECTURE, &mut architecture);
    let mut address = D3D12_FEATURE_DATA_GPU_VIRTUAL_ADDRESS_SUPPORT::default();
    let address_known = ask(device, D3D12_FEATURE_GPU_VIRTUAL_ADDRESS_SUPPORT, &mut address);
    let mut upload = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
    let upload_known = ask(device, D3D12_FEATURE_D3D12_OPTIONS16, &mut upload);
    let mut twenty = D3D12_FEATURE_DATA_D3D12_OPTIONS20::default();
    let twenty_known = ask(device, D3D12_FEATURE_D3D12_OPTIONS20, &mut twenty);
    let mut twelve = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
    let twelve_known = ask(device, D3D12_FEATURE_D3D12_OPTIONS12, &mut twelve);

    let line = format!(
        "caps: tiled={} heap_tier={} swizzle64k={} cross_adapter_row_major={} \
         va_bits={}/{} uma={} coherent={} tile_based={} gpu_upload={} \
         compute_write_watch={} enhanced_barriers={}",
        number(options_known, options.TiledResourcesTier.0),
        number(options_known, options.ResourceHeapTier.0),
        flag(options_known, options.StandardSwizzle64KBSupported.as_bool()),
        flag(options_known, options.CrossAdapterRowMajorTextureSupported.as_bool()),
        number(address_known, address.MaxGPUVirtualAddressBitsPerResource as i32),
        number(address_known, address.MaxGPUVirtualAddressBitsPerProcess as i32),
        flag(architecture_known, architecture.UMA.as_bool()),
        flag(architecture_known, architecture.CacheCoherentUMA.as_bool()),
        flag(architecture_known, architecture.TileBasedRenderer.as_bool()),
        flag(upload_known, upload.GPUUploadHeapSupported.as_bool()),
        flag(twenty_known, twenty.ComputeOnlyWriteWatchSupported.as_bool()),
        flag(twelve_known, twelve.EnhancedBarriersSupported.as_bool()),
    );
    let _ = LINE.set(line.clone());
    if on() {
        tracing::info!("{line}");
    } else {
        tracing::debug!("{line}");
    }
}

/// The line, for the memory line to print beside its own.
pub(crate) fn line() -> Option<&'static str> {
    LINE.get().map(String::as_str)
}
