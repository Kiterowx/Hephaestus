use super::tracker::{Image, Point, Track, finish_refinement};
#[cfg(unix)]
use libloading::Library;
#[cfg(windows)]
use libloading::os::windows::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
    mem, ptr,
};

type Handle = *mut c_void;
type DevicePtr = u64;
type Status = c_int;
type Init = unsafe extern "system" fn(c_uint) -> Status;
type GetDevice = unsafe extern "system" fn(*mut c_int, c_int) -> Status;
type DeviceName = unsafe extern "system" fn(*mut c_char, c_int, c_int) -> Status;
type Create = unsafe extern "system" fn(*mut Handle, c_uint, c_int) -> Status;
type Destroy = unsafe extern "system" fn(Handle) -> Status;
type Module = unsafe extern "system" fn(*mut Handle, *const c_void) -> Status;
type Function = unsafe extern "system" fn(*mut Handle, Handle, *const c_char) -> Status;
type Allocate = unsafe extern "system" fn(*mut DevicePtr, usize) -> Status;
type Upload = unsafe extern "system" fn(DevicePtr, *const c_void, usize) -> Status;
type Download = unsafe extern "system" fn(*mut c_void, DevicePtr, usize) -> Status;
type Launch = unsafe extern "system" fn(
    Handle,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    Handle,
    *mut *mut c_void,
    *mut *mut c_void,
) -> Status;

fn check(status: Status, operation: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("CUDA {operation}: {status}"))
    }
}

pub struct Cuda {
    _library: Library,
    context: Handle,
    destroy: Destroy,
    upload: Upload,
    download: Download,
    kernel: Handle,
    launch: Launch,
    reference: DevicePtr,
    current: DevicePtr,
    features: DevicePtr,
    output: DevicePtr,
    width: c_int,
    height: c_int,
    pub name: String,
}
impl Drop for Cuda {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.context);
        }
    }
}

impl Cuda {
    pub fn new([width, height]: [u32; 2]) -> Result<Self, String> {
        unsafe {
            #[cfg(unix)]
            let lib = {
                if cfg!(target_os = "macos") {
                    return Err("CUDA is unavailable on macOS. Select CPU or Auto.".into());
                }
                Library::new("libcuda.so.1").map_err(|e| e.to_string())?
            };
            #[cfg(windows)]
            let lib =
                Library::load_with_flags("nvcuda.dll", 0x00000800).map_err(|e| e.to_string())?;
            macro_rules! symbol {
                ($name:literal,$ty:ty) => {
                    *lib.get::<$ty>(concat!($name, "\0").as_bytes())
                        .map_err(|e| e.to_string())?
                };
            }
            let init = symbol!("cuInit", Init);
            let get = symbol!("cuDeviceGet", GetDevice);
            let device_name = symbol!("cuDeviceGetName", DeviceName);
            let create = symbol!("cuCtxCreate_v2", Create);
            let destroy = symbol!("cuCtxDestroy_v2", Destroy);
            let module = symbol!("cuModuleLoadData", Module);
            let func = symbol!("cuModuleGetFunction", Function);
            let alloc = symbol!("cuMemAlloc_v2", Allocate);
            let upload = symbol!("cuMemcpyHtoD_v2", Upload);
            let download = symbol!("cuMemcpyDtoH_v2", Download);
            let launch = symbol!("cuLaunchKernel", Launch);
            check(init(0), "init")?;
            let mut device = 0;
            check(get(&mut device, 0), "device")?;
            let mut name = [0i8; 256];
            check(device_name(name.as_mut_ptr(), 256, device), "name")?;
            let name = CStr::from_ptr(name.as_ptr()).to_string_lossy().into_owned();
            let mut context = ptr::null_mut();
            check(create(&mut context, 0, device), "context")?;
            let mut gpu = Self {
                _library: lib,
                context,
                destroy,
                upload,
                download,
                kernel: ptr::null_mut(),
                launch,
                reference: 0,
                current: 0,
                features: 0,
                output: 0,
                width: width as i32,
                height: height as i32,
                name,
            };
            let ptx = CString::new(include_str!("refine.ptx")).map_err(|e| e.to_string())?;
            let mut handle = ptr::null_mut();
            check(module(&mut handle, ptx.as_ptr().cast()), "module")?;
            check(func(&mut gpu.kernel, handle, c"refine".as_ptr()), "kernel")?;
            let size = width as usize * height as usize;
            check(alloc(&mut gpu.reference, size), "reference memory")?;
            check(alloc(&mut gpu.current, size), "frame memory")?;
            check(
                alloc(&mut gpu.features, 48 * 8 * mem::size_of::<f32>()),
                "feature memory",
            )?;
            check(
                alloc(&mut gpu.output, 48 * 3 * mem::size_of::<f32>()),
                "result memory",
            )?;
            Ok(gpu)
        }
    }
    pub fn set_reference(&self, image: &Image) -> Result<(), String> {
        check(
            unsafe { (self.upload)(self.reference, image.data.as_ptr().cast(), image.data.len()) },
            "upload reference",
        )
    }
    pub fn refine(
        &self,
        current: &Image,
        points: &[Point],
        initial: Track,
        planar: bool,
    ) -> Result<Track, String> {
        if points.is_empty() || points.len() > 48 {
            return Err("Invalid number of tracking points.".into());
        }
        let map = initial.map;
        let features: Vec<[f32; 8]> = points
            .iter()
            .map(|&[x, y]| {
                let q = map.point([x, y]);
                let dx = map.point([x + 1., y]);
                let dy = map.point([x, y + 1.]);
                [
                    x,
                    y,
                    q[0],
                    q[1],
                    dx[0] - q[0],
                    dx[1] - q[1],
                    dy[0] - q[0],
                    dy[1] - q[1],
                ]
                .map(|v| v as f32)
            })
            .collect();
        let n = points.len() as i32;
        let mut values = vec![[0f32; 3]; points.len()];
        unsafe {
            check(
                (self.upload)(
                    self.current,
                    current.data.as_ptr().cast(),
                    current.data.len(),
                ),
                "upload frame",
            )?;
            check(
                (self.upload)(
                    self.features,
                    features.as_ptr().cast(),
                    mem::size_of_val(&features[..]),
                ),
                "upload features",
            )?;
            let mut args = [
                ptr::from_ref(&self.reference).cast_mut().cast(),
                ptr::from_ref(&self.current).cast_mut().cast(),
                ptr::from_ref(&self.width).cast_mut().cast(),
                ptr::from_ref(&self.height).cast_mut().cast(),
                ptr::from_ref(&self.features).cast_mut().cast(),
                ptr::from_ref(&self.output).cast_mut().cast(),
                ptr::from_ref(&n).cast_mut().cast(),
            ];
            check(
                (self.launch)(
                    self.kernel,
                    1,
                    1,
                    1,
                    64,
                    1,
                    1,
                    0,
                    ptr::null_mut(),
                    args.as_mut_ptr(),
                    ptr::null_mut(),
                ),
                "launch",
            )?;
            check(
                (self.download)(
                    values.as_mut_ptr().cast(),
                    self.output,
                    mem::size_of_val(&values[..]),
                ),
                "read refinement",
            )?;
        }
        let pairs: Vec<_> = points
            .iter()
            .zip(values)
            .filter_map(|(&p, [x, y, ok])| {
                let q = [x as f64, y as f64];
                let old = map.point(p);
                (ok > 0. && (q[0] - old[0]).hypot(q[1] - old[1]) < 1.5).then_some((p, q))
            })
            .collect();
        Ok(finish_refinement(pairs, initial, planar))
    }
}
