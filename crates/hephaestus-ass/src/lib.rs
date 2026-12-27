#[cfg(feature = "contours")]
pub mod contours;
mod path;
pub fn drawing_script(w: u32, h: u32, lines: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    use std::fmt::Write;
    let mut ass = format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: {w}\nPlayResY: {h}\nScaledBorderAndShadow: yes\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: D,Arial,20,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,0,0,7,0,0,0,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    );
    for line in lines {
        let line = line.as_ref();
        writeln!(
            &mut ass,
            "Dialogue: 0,0:00:00.00,0:00:01.00,D,,0,0,0,,{line}"
        )
        .unwrap();
    }
    ass
}
use libloading::Library;
pub use path::{Shape, drawing_tokens};
use std::{
    ffi::{c_char, c_int, c_void},
    path::Path,
    ptr::{self, NonNull},
};

type Handle = *mut c_void;

#[repr(C)]
struct Image {
    w: c_int,
    h: c_int,
    stride: c_int,
    bitmap: *const u8,
    color: u32,
    x: c_int,
    y: c_int,
    next: *const Image,
    kind: c_int,
}

pub struct Overlay {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[cfg(feature = "gpui")]
impl Overlay {
    pub fn into_image(self) -> Result<std::sync::Arc<gpui::RenderImage>, String> {
        let image = image::RgbaImage::from_raw(self.width, self.height, self.bgra)
            .ok_or("Invalid ASS preview bitmap.")?;
        Ok(std::sync::Arc::new(gpui::RenderImage::new([
            image::Frame::new(image),
        ])))
    }
}

macro_rules! api {
    ($($name:ident($($ty:ty),*) -> $result:ty;)*) => {
        struct Api {
            $($name:unsafe extern "C" fn($($ty),*) -> $result,)*
            _library:Library
        }
        impl Api {
            fn load(library:Library)->Result<Self,String>{
                Ok(unsafe{Self{
                    $($name:*library.get(concat!(stringify!($name),"\0").as_bytes()).map_err(|e|e.to_string())?,)*
                    _library:library
                }})
            }
        }
    }
}

api! {
    ass_library_init()->Handle;
    ass_library_done(Handle)->();
    ass_renderer_init(Handle)->Handle;
    ass_renderer_done(Handle)->();
    ass_set_frame_size(Handle,c_int,c_int)->();
    ass_set_storage_size(Handle,c_int,c_int)->();
    ass_set_fonts(Handle,*const c_char,*const c_char,c_int,*const c_char,c_int)->();
    ass_read_memory(Handle,*mut c_char,usize,*const c_char)->Handle;
    ass_free_track(Handle)->();
    ass_render_frame(Handle,Handle,i64,*mut c_int)->*const Image;
}

#[cfg(windows)]
fn load_library(dir: &Path) -> Result<Library, String> {
    use libloading::os::windows::Library as WindowsLibrary;
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    let dir = hephaestus_platform::dll_search_path(dir)?;
    let file = ["libass-9.dll", "libass.dll"]
        .into_iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())
        .ok_or("The libass renderer is missing from the installation.")?;
    unsafe {
        WindowsLibrary::load_with_flags(
            file,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map(Into::into)
    .map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn load_library(dir: &Path) -> Result<Library, String> {
    #[cfg(target_os = "macos")]
    let (name, locations) = (
        "libass.9.dylib",
        &["/opt/homebrew/lib", "/usr/local/lib", "/opt/local/lib"],
    );
    #[cfg(target_os = "linux")]
    let (name, locations) = (
        "libass.so.9",
        &[
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
            "/usr/lib64",
            "/usr/lib",
            "/usr/local/lib",
            "/lib64",
            "/lib",
        ],
    );
    let file = std::iter::once(dir)
        .chain(locations.iter().map(Path::new))
        .filter(|root| root.is_absolute())
        .map(|root| root.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            format!("{name} is missing. Install libass or place it in the libs directory.")
        })?;
    unsafe { Library::new(&file) }.map_err(|e| format!("{}: {e}", file.display()))
}

pub struct Renderer {
    api: Api,
    library: NonNull<c_void>,
    renderer: NonNull<c_void>,
    track: Option<NonNull<c_void>>,
    script: String,
    width: u32,
    height: u32,
}

impl Renderer {
    pub fn installed(width: u32, height: u32) -> Result<Self, String> {
        let root =
            hephaestus_platform::root().ok_or("The executable has no installation directory.")?;
        Self::open(&root.join("libs"), width, height)
    }

    pub fn open(directory: &Path, width: u32, height: u32) -> Result<Self, String> {
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 134217728 {
            return Err("Invalid ASS preview dimensions.".into());
        }
        let api = Api::load(load_library(directory)?)?;
        let library = NonNull::new(unsafe { (api.ass_library_init)() })
            .ok_or("Could not initialize libass.")?;
        let Some(renderer) = NonNull::new(unsafe { (api.ass_renderer_init)(library.as_ptr()) })
        else {
            unsafe { (api.ass_library_done)(library.as_ptr()) };
            return Err("Could not initialize the ASS renderer.".into());
        };
        unsafe {
            (api.ass_set_frame_size)(renderer.as_ptr(), width as i32, height as i32);
            (api.ass_set_storage_size)(renderer.as_ptr(), width as i32, height as i32);
            (api.ass_set_fonts)(
                renderer.as_ptr(),
                ptr::null(),
                c"sans-serif".as_ptr(),
                if cfg!(windows) { 4 } else { 1 },
                ptr::null(),
                1,
            );
        }
        Ok(Self {
            api,
            library,
            renderer,
            track: None,
            script: String::new(),
            width,
            height,
        })
    }

    pub fn render(&mut self, script: &str, time_ms: i64) -> Result<Option<Overlay>, String> {
        if self.track.is_none() || self.script != script {
            if script.contains('\0') {
                return Err("The ASS script contains an embedded NUL.".into());
            }
            let mut buffer = script.as_bytes().to_vec();
            buffer.push(0);
            let new = unsafe {
                (self.api.ass_read_memory)(
                    self.library.as_ptr(),
                    buffer.as_mut_ptr().cast(),
                    script.len(),
                    ptr::null(),
                )
            };
            let new = NonNull::new(new).ok_or("libass could not read the subtitle script.")?;
            if let Some(old) = self.track.replace(new) {
                unsafe {
                    (self.api.ass_free_track)(old.as_ptr());
                }
            }
            self.script.clear();
            self.script.push_str(script);
        }
        let images = unsafe {
            (self.api.ass_render_frame)(
                self.renderer.as_ptr(),
                self.track.unwrap().as_ptr(),
                time_ms,
                ptr::null_mut(),
            )
        };
        let mut first = images;
        let (mut x0, mut y0, mut x1, mut y1) = (self.width, self.height, 0, 0);
        while let Some(img) = unsafe { first.as_ref() } {
            first = img.next;
            if img.w == 0 || img.h == 0 {
                continue;
            }
            if img.w < 0
                || img.h < 0
                || img.stride < img.w
                || img.x < 0
                || img.y < 0
                || img.bitmap.is_null()
                || i64::from(img.x) + i64::from(img.w) > i64::from(self.width)
                || i64::from(img.y) + i64::from(img.h) > i64::from(self.height)
            {
                return Err("libass returned invalid bitmap bounds.".into());
            }
            x0 = x0.min(img.x as u32);
            y0 = y0.min(img.y as u32);
            x1 = x1.max((img.x + img.w) as u32);
            y1 = y1.max((img.y + img.h) as u32);
        }
        if x0 >= x1 || y0 >= y1 {
            return Ok(None);
        }
        let (width, height) = (x1 - x0, y1 - y0);
        let mut bgra = vec![0u8; width as usize * height as usize * 4];
        let mut current = images;
        while let Some(img) = unsafe { current.as_ref() } {
            current = img.next;
            if img.w == 0 || img.h == 0 {
                continue;
            }
            let [r, g, b, t] = img.color.to_be_bytes();
            for row in 0..img.h as usize {
                let mask = unsafe {
                    std::slice::from_raw_parts(
                        img.bitmap.add(row * img.stride as usize),
                        img.w as usize,
                    )
                };
                let start = ((img.y as usize - y0 as usize + row) * width as usize
                    + img.x as usize
                    - x0 as usize)
                    * 4;
                for (px, &coverage) in bgra[start..start + mask.len() * 4]
                    .chunks_exact_mut(4)
                    .zip(mask)
                {
                    let alpha = (u32::from(255 - t) * u32::from(coverage) + 127) / 255;
                    for (dst, src) in px.iter_mut().zip([b, g, r, 255]) {
                        *dst = ((u32::from(src) * alpha + u32::from(*dst) * (255 - alpha) + 127)
                            / 255) as u8;
                    }
                }
            }
        }
        for pixel in bgra.chunks_exact_mut(4) {
            let alpha = u32::from(pixel[3]);
            if alpha != 0 && alpha != 255 {
                for c in &mut pixel[..3] {
                    *c = ((u32::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        Ok(Some(Overlay {
            x: x0,
            y: y0,
            width,
            height,
            bgra,
        }))
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            if let Some(track) = self.track {
                (self.api.ass_free_track)(track.as_ptr());
            }
            (self.api.ass_renderer_done)(self.renderer.as_ptr());
            (self.api.ass_library_done)(self.library.as_ptr());
        }
    }
}
