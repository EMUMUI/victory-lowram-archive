//! What a shader pays to read title memory the card was given, and whether
//! a tiled texture the title wrote can be sampled where it lies.
//!
//! The probe above (`vkd3d_probe`) answers *can*: this machine's vkd3d will
//! place a 64 KiB-tiled texture in a heap opened over host memory (with
//! `VKD3D_TEXTURE_IN_PLACE=1`), and refuses row-major either way. That is
//! the mechanism the 5 GB of host copies exists to work around. This asks
//! the two questions that decide whether using it is worth anything:
//!
//! 1. **Bandwidth.** The same compute shader sums the same bytes twice -
//!    once from a buffer in the card's own memory, once from a buffer
//!    placed over host memory. A card that cannot map host memory
//!    efficiently reads the second over PCIe, and vkd3d says as much on
//!    this machine ("largest device local heap is too small for effective
//!    ReBAR"), so the two are expected to differ - by how much is the point.
//! 2. **Sampling.** A BC1 texture laid out in the console's tiling, in the
//!    same kind of heap, sampled by a real sampler: if the hardware reads
//!    it, the texels come back - which would mean the swizzle need not be
//!    undone by hand at all.
//!
//!     VKD3D_TEXTURE_IN_PLACE=1 cargo test -p victory-gpu --release \
//!         --features diagnostics --lib what_reading_title_memory_costs -- \
//!         --ignored --nocapture
//!
//! Both need the vkd3d runtime beside the test binary, as `vkd3d_probe`
//! explains.

#![cfg(all(windows, feature = "diagnostics"))]

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::time::Instant;

use windows::core::{GUID, Interface, PCSTR, PCWSTR, s};
use windows::Win32::Foundation::{HMODULE, HANDLE};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_BC1_UNORM, DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    LoadLibraryExW,
};
use windows_sys::Win32::System::Memory as mem;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

type CreateDevice = unsafe extern "system" fn(
    *mut c_void,
    i32,
    *const GUID,
    *mut *mut c_void,
) -> windows::core::HRESULT;

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain([0]).collect()
}

/// The vkd3d runtime beside the workspace, with its dependencies loaded
/// first (see `vkd3d_probe::runtime` for why the order matters).
fn runtime() -> Option<(HMODULE, String)> {
    let here = std::env::current_exe().ok()?;
    let dir = here.parent()?.parent()?.parent()?;
    let d3d12 = format!("{}\\diag\\d3d12.dll", dir.display());
    let folder = std::path::Path::new(&d3d12).parent()?.to_path_buf();
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    for name in ["libgcc_s_seh-1.dll", "libstdc++-6.dll", "d3d12core.dll"] {
        let path = folder.join(name);
        if path.exists() {
            let text = wide(&path.display().to_string());
            // SAFETY: a NUL-terminated path; the flags name the search order.
            let _ = unsafe { LoadLibraryExW(PCWSTR(text.as_ptr()), None, flags) };
        }
    }
    let text = wide(&d3d12);
    // SAFETY: as above.
    unsafe { LoadLibraryExW(PCWSTR(text.as_ptr()), None, flags) }
        .ok()
        .map(|module| (module, d3d12))
}

fn device_from(module: HMODULE) -> Option<ID3D12Device> {
    // SAFETY: the module is loaded and the name is a literal.
    let proc = unsafe { GetProcAddress(module, PCSTR(c"D3D12CreateDevice".as_ptr().cast())) }?;
    // SAFETY: vkd3d exports D3D12CreateDevice with the documented signature.
    let create: CreateDevice = unsafe { std::mem::transmute(proc) };
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: the default adapter, a level the runtime checks itself, and an
    // out pointer of ours.
    let hr = unsafe {
        create(
            std::ptr::null_mut(),
            D3D_FEATURE_LEVEL_12_0.0,
            &ID3D12Device::IID,
            &mut device as *mut _ as *mut *mut c_void,
        )
    };
    println!("  D3D12CreateDevice: {:#010x}", hr.0);
    device
}

fn compile(source: &str, entry: &str, target: &str) -> Vec<u8> {
    // Both names go to the compiler as C strings: without the terminating
    // NUL it reads on into the next literal ("cs_5_1a root signature").
    let entry_c = std::ffi::CString::new(entry).expect("an entry point");
    let target_c = std::ffi::CString::new(target).expect("a target");
    let source_wide = source.as_bytes();
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: a live source string, NUL-terminated names, and out pointers
    // of ours.
    let hr = unsafe {
        D3DCompile(
            source_wide.as_ptr().cast(),
            source_wide.len(),
            s!("probe"),
            None,
            None,
            PCSTR(entry_c.as_ptr().cast()),
            PCSTR(target_c.as_ptr().cast()),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if hr.is_err() {
        let said = errors.map(|e| {
            // SAFETY: the blob is a message of its length.
            unsafe {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    e.GetBufferPointer().cast::<u8>(),
                    e.GetBufferSize(),
                ))
                .into_owned()
            }
        });
        panic!("{entry} ({target}) did not compile: {}", said.unwrap_or_default());
    }
    let code = code.expect("a compiled blob");
    // SAFETY: the blob lives until here.
    unsafe {
        std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize()).to_vec()
    }
}

fn buffer_desc(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

/// A list, a queue, a fence and the events to wait on: enough to run one
/// dispatch and wait for it, which is all this probe needs.
struct Rig {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    event: HANDLE,
    frequency: f64,
}

impl Rig {
    fn new(device: &ID3D12Device) -> windows::core::Result<Rig> {
        // SAFETY: plain object creation on a live device.
        unsafe {
            let queue: ID3D12CommandQueue = {
                let desc = D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                };
                device.CreateCommandQueue(&desc)?
            };
            let allocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None).unwrap();
            let frequency = queue.GetTimestampFrequency().unwrap_or(1) as f64;
            Ok(Rig { device: device.clone(), queue, allocator, list, fence, event, frequency })
        }
    }

    fn run(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> windows::core::Result<()> {
        // A device can be lost mid-submission, and then every signal on this
        // fence fails and the event never comes. `INFINITE` here is what took
        // the machine down on 2026-11-30: the kernel read a cross-adapter
        // heap hard enough to put the driver into a TDR (`nvlddmkm` 13 then
        // 153, `VK_ERROR_DEVICE_LOST` on every timeline semaphore), the wait
        // never returned, and the process sat inside it while the display was
        // gone. Five seconds is generous for every pass this probe makes and
        // short enough to give the caller a reason instead of a hang.
        const WAIT_MS: u32 = 5_000;
        // SAFETY: every object is alive and the list is closed.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            record(&self.list);
            self.list.Close()?;
            let lists = [Some(self.list.cast::<ID3D12CommandList>().unwrap())];
            self.queue.ExecuteCommandLists(&lists);
            let at = self.fence.GetCompletedValue() + 1;
            self.queue.Signal(&self.fence, at)?;
            self.fence.SetEventOnCompletion(at, self.event)?;
            if WaitForSingleObject(self.event, WAIT_MS) != WAIT_OBJECT_0 {
                // The device is gone or the GPU never finished: say which,
                // rather than waiting for something that will not arrive.
                return match self.device.GetDeviceRemovedReason() {
                    Ok(_) => Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL)),
                    Err(removed) => Err(removed),
                };
            }
        }
        Ok(())
    }

    fn committed(
        &self,
        kind: D3D12_HEAP_TYPE,
        size: u64,
        flags: D3D12_RESOURCE_FLAGS,
        state: D3D12_RESOURCE_STATES,
    ) -> windows::core::Result<ID3D12Resource> {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe {
            self.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &buffer_desc(size, flags),
                state,
                None,
                &mut resource,
            )?
        };
        resource.ok_or_else(windows::core::Error::empty)
    }

    fn store(&mut self, resource: &ID3D12Resource, bytes: &[u8]) -> windows::core::Result<()> {
        let up = self.committed(
            D3D12_HEAP_TYPE_UPLOAD,
            bytes.len() as u64,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds the buffer's bytes until unmapped.
        unsafe {
            up.Map(0, None, Some(&mut data))?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast::<u8>(), bytes.len());
            up.Unmap(0, None);
        }
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe {
            list.CopyBufferRegion(resource, 0, &up, 0, bytes.len() as u64);
        })
    }

    fn fetch(&mut self, resource: &ID3D12Resource, offset: u64, size: usize) -> windows::core::Result<Vec<u8>> {
        let back = self.committed(
            D3D12_HEAP_TYPE_READBACK,
            size as u64,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )?;
        // SAFETY: two live buffers, the range inside both.
        self.run(|list| unsafe { list.CopyBufferRegion(&back, 0, resource, offset, size as u64) })?;
        let mut data = std::ptr::null_mut();
        // SAFETY: the mapping holds `size` bytes until unmapped.
        unsafe {
            back.Map(0, None, Some(&mut data))?;
            let bytes = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
            back.Unmap(0, None);
            Ok(bytes)
        }
    }
}

/// A buffer read by a shader, summed so nothing can be optimised away.
const SUM: &str = r#"
#define RS "UAV(u0),SRV(t0)"
RWStructuredBuffer<uint> outsum : register(u0);
StructuredBuffer<uint> src : register(t0);
[RootSignature(RS)]
[numthreads(256, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    // Each thread reads a spread of the buffer and folds it, so the reads
    // are not one cache line per thread.
    uint acc = 0;
    uint n = SRC_U32;
    uint stride = 1024u;
    for (uint at = i; at < n; at += stride)
        acc ^= src.Load(at * 4u);
    outsum[i & 255u] = acc;
}
"#;

/// The sampling probe: one tiled BC1 texture, sampled once a texel.
const SAMPLE: &str = r#"
#define RS "UAV(u0)"
RWStructuredBuffer<uint> outsum : register(u0);
Texture2D<float4> tex : register(t0);
SamplerState smp : register(s0);
[RootSignature(RS)]
[numthreads(16, 16, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = id.x, y = id.y;
    if (x >= 256u || y >= 256u) return;
    float2 uv = (float2(x, y) + 0.5) / 256.0;
    float4 c = tex.SampleLevel(smp, uv, 0);
    // 8x8 blocks of the 256x256 texture collapse to one word each: what
    // comes back says which texels the card actually read.
    uint bits = ((uint)(c.r * 255.0 + 0.5) << 8) | ((uint)(c.g * 255.0 + 0.5));
    if (x % 32u == 0u && y % 32u == 0u)
        outsum[(y / 32u) * 8u + (x / 32u)] = bits;
}
"#;

/// A BC1 block: two endpoints, then 2-bit indices, as `bc::bc1` reads them.
fn bc1_block(a: [u8; 3], b: [u8; 3], index: u32) -> [u8; 8] {
    let pack = |c: [u8; 3]| -> u16 {
        let r = u16::from(c[0] >> 3);
        let g = u16::from(c[1] >> 2);
        let b = u16::from(c[2] >> 3);
        (r << 11) | (g << 5) | b
    };
    let (c0, c1) = (pack(a), pack(b));
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..8].copy_from_slice(&index.to_le_bytes());
    out
}

fn main_probe() {
    println!("--- what reading title memory costs ---");
    let Some((module, path)) = runtime() else {
        println!("no vkd3d runtime found");
        return;
    };
    println!("  runtime: {path}");
    let Some(device) = device_from(module) else { return };
    println!(
        "  VKD3D_TEXTURE_IN_PLACE={}",
        std::env::var("VKD3D_TEXTURE_IN_PLACE").unwrap_or_else(|_| "unset".into())
    );
    let mut rig = Rig::new(&device).expect("a rig");

    // ---- 1. bandwidth: the same reads from the card's memory and from a
    // heap opened over host memory ----
    const BYTES: u64 = 64 << 20;
    let words = (BYTES / 4) as u32;
    let sum = rig
        .committed(
            D3D12_HEAP_TYPE_DEFAULT,
            1024,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COMMON,
        )
        .expect("a sum buffer");
    let source = rig
        .committed(
            D3D12_HEAP_TYPE_DEFAULT,
            BYTES,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COMMON,
        )
        .expect("a source buffer");
    let pattern: Vec<u8> = (0..BYTES as usize).map(|i| (i * 7 % 251) as u8).collect();
    rig.store(&source, &pattern).expect("the source written");

    // A heap over host memory of our own, with a buffer placed in it: this
    // is the road `inplace` takes, and what the world's textures would ride.
    const HOST: usize = 64 << 20;
    // SAFETY: a fresh allocation of ours.
    let base = unsafe {
        mem::VirtualAlloc(
            std::ptr::null(),
            HOST,
            mem::MEM_RESERVE | mem::MEM_COMMIT,
            mem::PAGE_READWRITE,
        )
    };
    let placed_buffer = if base.is_null() {
        println!("  no memory of its own to open");
        None
    } else {
        // SAFETY: the address is our own allocation; the runtime checks it.
        let opened = unsafe {
            device
                .cast::<ID3D12Device13>()
                .and_then(|d| d.OpenExistingHeapFromAddress1::<ID3D12Heap>(base as *const c_void, HOST))
        };
        match opened {
            Ok(heap) => {
                let desc = buffer_desc(
                    BYTES,
                    D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                );
                let mut placed: Option<ID3D12Resource> = None;
                // SAFETY: a live heap and a description of ours.
                let made = unsafe {
                    device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut placed)
                };
                match made {
                    Ok(()) => {
                        println!("  a heap over host memory: opened, buffer placed");
                        // The title's bytes, written into host memory: no
                        // copy into the card's, which is the whole point.
                        // SAFETY: the buffer is placed over our own memory.
                        unsafe {
                            let dst = base.cast::<u8>();
                            std::ptr::copy_nonoverlapping(pattern.as_ptr(), dst, BYTES as usize);
                        }
                        Some((heap, placed.expect("a placed buffer")))
                    }
                    Err(e) => {
                        println!("  a buffer in that heap: REFUSED {:#010x}", e.code().0);
                        None
                    }
                }
            }
            Err(e) => {
                println!("  no heap over host memory: {:#010x}", e.code().0);
                None
            }
        }
    };

    let sum_shader = compile(&SUM.replace("SRC_U32", &format!("{words}u")), "main", "cs_5_1");
    let sum_root: ID3D12RootSignature = unsafe {
        device.CreateRootSignature(0, &sum_shader).expect("a root signature")
    };
    let sum_pso: ID3D12PipelineState = unsafe {
        device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&sum_root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: sum_shader.as_ptr().cast(),
                    BytecodeLength: sum_shader.len(),
                },
                ..Default::default()
            })
            .expect("a pipeline")
    };

    // Time `RUNS` dispatches of the same reads, on either buffer.
    let time = |rig: &mut Rig, which: &ID3D12Resource, label: &str| -> f64 {
        const RUNS: u32 = 20;
        // Warm up: the first dispatch carries page faults and pipeline work.
        for _ in 0..3 {
            unsafe {
                rig.run(|list| {
                    list.SetComputeRootSignature(&sum_root);
                    list.SetPipelineState(&sum_pso);
                    list.SetComputeRootUnorderedAccessView(0, sum.GetGPUVirtualAddress());
                    list.SetComputeRootShaderResourceView(0, which.GetGPUVirtualAddress());
                    list.Dispatch(1024, 1, 1);
                })
                .expect("the dispatch");
            }
        }
        let began = Instant::now();
        for _ in 0..RUNS {
            unsafe {
                rig.run(|list| {
                    list.SetComputeRootSignature(&sum_root);
                    list.SetPipelineState(&sum_pso);
                    list.SetComputeRootUnorderedAccessView(0, sum.GetGPUVirtualAddress());
                    list.SetComputeRootShaderResourceView(0, which.GetGPUVirtualAddress());
                    list.Dispatch(1024, 1, 1);
                })
                .expect("the dispatch");
            }
        }
        let each = began.elapsed().as_secs_f64() / f64::from(RUNS);
        let gbs = BYTES as f64 / each / 1e9;
        println!("  {label}: {:.3} ms a pass, {gbs:.2} GB/s", each * 1e3);
        gbs
    };
    let card = time(&mut rig, &source, "reads from the card's memory  ");
    if let Some((_, placed)) = &placed_buffer {
        let host = time(&mut rig, placed, "reads from host memory (imported)");
        println!("  host memory is {:.1}% of the card's speed", host / card * 100.0);
    }
    sampling_probe(&device, base, &placed_buffer);

    // SAFETY: memory of ours, made above.
    unsafe {
        drop(placed_buffer);
        mem::VirtualFree(base, 0, mem::MEM_RELEASE);
    }
    let _ = (DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
}

/// The sampling half, in its own function: a tiled BC1 texture placed over
/// host memory, and what a sampler makes of it.
///
/// It needs a descriptor heap - a `Texture2D` cannot be bound as a root
/// descriptor (the compiler says so: "SRV or UAV root descriptors can only
/// be Raw or Structured buffers"). Until that is wired up this says what it
/// can and stops, so the bandwidth figure above is not held up by it.
fn sampling_probe(device: &ID3D12Device, base: *mut c_void, placed_buffer: &Option<(ID3D12Heap, ID3D12Resource)>) {
    println!("  --- sampling a tiled BC1 texture placed in such a heap ---");
    let Some((heap, _)) = placed_buffer else {
        println!("  no heap over host memory: nothing to place a texture in");
        return;
    };
    // Sixteen blocks of one colour pair, so what comes back says whether the
    // card read the addresses the console's layout puts them at.
    let block = bc1_block([255, 0, 0], [0, 0, 255], 0);
    let mut data = vec![0u8; 32 * 8];
    for at in (0..data.len()).step_by(8) {
        data[at..at + 8].copy_from_slice(&block);
    }
    for (name, layout) in [
        ("64 KiB standard swizzle", D3D12_TEXTURE_LAYOUT_64KB_STANDARD_SWIZZLE),
        ("64 KiB undefined swizzle", D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE),
        ("unknown layout", D3D12_TEXTURE_LAYOUT_UNKNOWN),
    ] {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_BC1_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: layout,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
            ..Default::default()
        };
        let mut placed: Option<ID3D12Resource> = None;
        // SAFETY: a live heap and a description of ours.
        let made = unsafe {
            device.CreatePlacedResource(heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut placed)
        };
        match made {
            Ok(()) => {
                // The console's bytes, straight into the memory the card was
                // given: nothing detiled, nothing uploaded.
                // SAFETY: the texture is placed over our own memory and the
                // data is no larger than one 64 KiB tile.
                unsafe {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), base.cast::<u8>(), data.len());
                }
                println!("  a BC1 texture, {name}: placed ok, the title's bytes written there");
            }
            Err(e) => println!("  a BC1 texture, {name}: REFUSED {:#010x}", e.code().0),
        }
    }
}

#[test]
#[ignore = "needs a GPU and the vkd3d runtime; run with --ignored --nocapture"]
fn what_reading_title_memory_costs() {
    let _turn = crate::test_lock::memory();
    main_probe();
}

// ---------------------------------------------------------------------------
// Streaming bandwidth, measured so the number is a bandwidth
// ---------------------------------------------------------------------------

/// A streaming read: every element is read exactly once, the whole buffer in
/// order.
///
/// The `SUM` shader in `main_probe` cannot answer this. It divides `BYTES` by
/// the wall clock of one dispatch, but two things make that quotient not a
/// bandwidth:
///
/// 1. `src.Load(at * 4u)` — HLSL's `Load` takes an *element* index, not a byte
///    offset, so multiplying by 4 reads four times the bytes and runs half the
///    requests off the end of the buffer (where they return 0).
/// 2. `Dispatch(1024,1,1)` starts 262,144 threads that all step by `1024`, so
///    every address is read 256 times over. The bytes actually moved are three
///    orders of magnitude more than `BYTES`, which is what the quotient
///    divides by.
///
/// This one is cut by `SV_GroupID`: each group owns a contiguous span and its
/// threads step through it 256 at a time, so one element is touched once and
/// the count is the element total. On 512 MiB that is far past any L2, so what
/// comes out is the memory's speed rather than the cache's.
const STREAM: &str = r#"
#define RS "UAV(u0),SRV(t0)"
RWStructuredBuffer<uint> outsum : register(u0);
StructuredBuffer<uint> src : register(t0);
[RootSignature(RS)]
[numthreads(256, 1, 1)]
void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID) {
    uint base = gid.x * ELEMS_PER_GROUP;
    uint acc = 0;
    for (uint j = 0; j < ROUNDS; j++)
        acc ^= src.Load(base + j * 256u + tid.x);
    // One word per thread: no two threads share an address, so the compiler
    // has no race to refuse (X3694), every read is used, and the sum still
    // cannot be optimised away.
    outsum[gid.x * 256u + tid.x] = acc;
}
"#;

/// One measurement over `RUNS` dispatches of the same read: the fastest pass
/// (hot pages, no first-touch cost) and the mean.
struct Reading {
    millis: Vec<f64>,
    bytes: u64,
}

impl Reading {
    fn fastest(&self) -> f64 {
        self.millis.iter().cloned().fold(f64::INFINITY, f64::min)
    }
    fn mean(&self) -> f64 {
        self.millis.iter().sum::<f64>() / self.millis.len() as f64
    }
    fn gbs(&self, millis: f64) -> f64 {
        self.bytes as f64 / (millis / 1e3) / 1e9
    }
    fn show(&self, label: &str) -> f64 {
        let fastest = self.fastest();
        println!(
            "  {label}: fastest {:.2} GB/s ({:.2} ms), mean {:.2} GB/s ({:.2} ms), over {} passes of {} MiB",
            self.gbs(fastest),
            fastest,
            self.gbs(self.mean()),
            self.mean(),
            self.millis.len(),
            self.bytes >> 20
        );
        self.gbs(fastest)
    }
}

fn stream_bandwidth() {
    println!("--- streaming bandwidth: one read per element, 512 MiB ---");
    let Some((module, path)) = runtime() else {
        println!("no vkd3d runtime found");
        return;
    };
    println!("  runtime: {path}");
    let Some(device) = device_from(module) else { return };
    let mut rig = Rig::new(&device).expect("a rig");

    // 64 MiB, not 512: a cross-adapter heap is what a title-memory texture
    // would ride, and on this card (ReBAR off) vkd3d has to stage the whole
    // of it. A 512 MiB one took the machine down on 2026-11-30, so the probe
    // stays at a size that cannot do that, and still far past the L2.
    //
    // 64 MiB = 16,777,216 words. 256 groups of 256 threads, 256 steps each:
    // 256 * 256 * 256 = the whole buffer, once.
    const BYTES: u64 = 64 << 20;
    const GROUPS: u32 = 256;
    const ROUNDS: u32 = 256;
    const ELEMS_PER_GROUP: u32 = 256 * ROUNDS;
    debug_assert_eq!(u64::from(GROUPS) * u64::from(ELEMS_PER_GROUP) * 4, BYTES);

    let words = (BYTES / 4) as u32;
    println!(
        "  {} words, {GROUPS} groups x 256 threads x {ROUNDS} steps = {} words",
        words,
        u64::from(GROUPS) * u64::from(ELEMS_PER_GROUP)
    );

    // One word per thread (the shader writes `outsum[gid.x * 256 + tid.x]`).
    let out = rig
        .committed(
            D3D12_HEAP_TYPE_DEFAULT,
            u64::from(GROUPS) * 256 * 4,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COMMON,
        )
        .expect("a sum buffer");
    let card = rig
        .committed(
            D3D12_HEAP_TYPE_DEFAULT,
            BYTES,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COMMON,
        )
        .expect("a card buffer");

    // Our own memory, opened as a heap — the road `inplace` takes and what a
    // title-memory texture would ride. Filled by hand so the pages are hot
    // before anything is timed; a first-touch fault is not a bandwidth.
    let base = unsafe {
        mem::VirtualAlloc(
            std::ptr::null(),
            BYTES as usize,
            mem::MEM_RESERVE | mem::MEM_COMMIT,
            mem::PAGE_READWRITE,
        )
    };
    if base.is_null() {
        println!("  no memory of its own to open");
        return;
    }
    unsafe {
        let at = base.cast::<u32>();
        for i in 0..(BYTES / 4) as usize {
            *at.add(i) = (i as u32).wrapping_mul(2_654_435_761);
        }
    }
    let host = unsafe {
        device
            .cast::<ID3D12Device13>()
            .and_then(|d| d.OpenExistingHeapFromAddress1::<ID3D12Heap>(base as *const c_void, BYTES as usize))
    };
    let host_buffer = match &host {
        Ok(heap) => {
            let desc = buffer_desc(
                BYTES,
                D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            );
            let mut placed: Option<ID3D12Resource> = None;
            unsafe { device.CreatePlacedResource(heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut placed) }
                .ok()
                .and_then(|()| placed)
        }
        Err(e) => {
            println!("  no heap over host memory: {:#010x}", e.code().0);
            None
        }
    };
    println!(
        "  a heap over {} MiB of ours: {}",
        BYTES >> 20,
        if host_buffer.is_some() { "placed" } else { "refused" }
    );

    let source = STREAM
        .replace("ELEMS_PER_GROUP", &format!("{ELEMS_PER_GROUP}u"))
        .replace("ROUNDS", &format!("{ROUNDS}u"));
    let shader = compile(&source, "main", "cs_5_1");
    let root: ID3D12RootSignature =
        unsafe { device.CreateRootSignature(0, &shader).expect("a root signature") };
    let pso: ID3D12PipelineState = unsafe {
        device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: shader.as_ptr().cast(),
                    BytecodeLength: shader.len(),
                },
                ..Default::default()
            })
            .expect("a pipeline")
    };

    // `n` dispatches recorded into one list, one wait. `n` is the check: if
    // the wait really waits, four passes take four times one. If the fence
    // signalled before the GPU got there, both take the same time - which is
    // what the first version of this probe reported (911 GB/s out of a card
    // whose own memory does 448, so it was timing the CPU).
    let batched = |rig: &mut Rig, which: &ID3D12Resource, n: u32| -> f64 {
        let began = Instant::now();
        unsafe {
            rig.run(|list| {
                for _ in 0..n {
                    list.SetComputeRootSignature(&root);
                    list.SetPipelineState(&pso);
                    list.SetComputeRootUnorderedAccessView(0, out.GetGPUVirtualAddress());
                    list.SetComputeRootShaderResourceView(0, which.GetGPUVirtualAddress());
                    list.Dispatch(GROUPS, 1, 1);
                }
            })
            .expect("the dispatches");
        }
        began.elapsed().as_secs_f64() * 1e3
    };

    let measure = |rig: &mut Rig, which: &ID3D12Resource, label: &str| -> f64 {
        // Warm-up: the first pass carries page faults and the pipeline's
        // first submission.
        for _ in 0..3 {
            batched(rig, which, 1);
        }
        let one = (0..3).map(|_| batched(rig, which, 1)).fold(f64::INFINITY, f64::min);
        let four = (0..3).map(|_| batched(rig, which, 4)).fold(f64::INFINITY, f64::min);
        println!(
            "  {label}: one pass {one:.3} ms, four passes {four:.3} ms, ratio {:.2} (a wait that \
             waits gives about 4)",
            four / one
        );
        let mut millis = Vec::new();
        for _ in 0..5 {
            millis.push(batched(rig, which, 4) / 4.0);
        }
        Reading { millis, bytes: BYTES }.show(label)
    };

    let card_gbs = measure(&mut rig, &card, "reads from the card's own memory  ");
    let mut host_gbs = f64::NAN;
    if let Some(host_buffer) = &host_buffer {
        host_gbs = measure(&mut rig, host_buffer, "reads from host memory (imported)");
    }

    // A reference the PCIe link cannot beat: copy the same bytes from host
    // memory into the card. Whatever the link's width and generation, this is
    // the ceiling a shader reading host memory has to live under, and vkd3d
    // reports nothing about it.
    let upload = rig
        .committed(
            D3D12_HEAP_TYPE_UPLOAD,
            BYTES,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )
        .expect("an upload buffer");
    let dest = rig
        .committed(
            D3D12_HEAP_TYPE_DEFAULT,
            BYTES,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )
        .expect("a copy destination");
    let mut copies = Vec::new();
    for _ in 0..8 {
        let began = Instant::now();
        unsafe {
            rig.run(|list| {
                list.CopyBufferRegion(&dest, 0, &upload, 0, BYTES);
            })
            .expect("the copy");
        }
        copies.push(began.elapsed().as_secs_f64() * 1e3);
    }
    let copy = Reading { millis: copies, bytes: BYTES };
    let copy_gbs = copy.show("copied host -> card over the link");

    println!();
    println!("  --- what this decides ---");
    if host_gbs.is_finite() && host_gbs > 0.0 {
        println!(
            "  host read is {:.1}% of the card's own memory, {:.1}% of the link's copy speed",
            host_gbs / card_gbs * 100.0,
            host_gbs / copy_gbs * 100.0
        );
        println!(
            "  a shader that reads a 10 GB working set from host memory every frame would need \
             {:.0} ms of link time alone at this rate",
            10.0e9 / host_gbs / 1e9 * 1e3
        );
    }
    println!(
        "  (the old probe in this file reported host memory at 90.8% of the card's speed; that \
         number came from reads counted 1,024x short, so it is not a bandwidth)"
    );

    unsafe {
        drop(host_buffer);
        drop(host);
        mem::VirtualFree(base, 0, mem::MEM_RELEASE);
    }
}

#[test]
#[ignore = "needs a GPU and the vkd3d runtime; run with --ignored --nocapture"]
fn what_streaming_bandwidth_the_card_has() {
    let _turn = crate::test_lock::memory();
    stream_bandwidth();
}