//! Compiles the shader, and packs the icon, manifest and version details into an object file the linker
//! takes as is. Doing both here means the build needs nothing but Rust: no resource compiler, no SDK.

use std::{env, ffi::c_void, fs, path::PathBuf, ptr::null_mut};

fn main() {
    for f in ["build.rs", "src/shader.hlsl", "assets/icon.ico", "assets/app.manifest"] {
        println!("cargo:rerun-if-changed={f}");
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let hlsl = fs::read("src/shader.hlsl").unwrap();
    fs::write(out.join("vs.bin"), compile(&hlsl, c"VS", c"vs_4_0")).unwrap();
    fs::write(out.join("ps.bin"), compile(&hlsl, c"PS", c"ps_4_0")).unwrap();

    let obj = out.join("resources.o");
    fs::write(&obj, resource_object(&resources())).unwrap();
    println!("cargo:rustc-link-arg-bins={}", obj.display());

    // Link with the LLD that build.cmd puts here; it explains why.
    let tools = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("build/tools");
    assert!(tools.join("ld.exe").exists(), "run build.cmd first: it sets up the linker");
    println!("cargo:rustc-link-arg=-B{}", tools.display());
}

// ---------------------------------------------------------------- shader
#[link(name = "d3dcompiler_47", kind = "raw-dylib")]
unsafe extern "system" {
    fn D3DCompile(
        src: *const c_void,
        len: usize,
        name: *const i8,
        defines: *const c_void,
        include: *const c_void,
        entry: *const i8,
        target: *const i8,
        flags1: u32,
        flags2: u32,
        code: *mut *mut Blob,
        errors: *mut *mut Blob,
    ) -> i32;
}
#[repr(C)]
struct Blob {
    vtable: *const BlobVtable,
}
#[repr(C)]
struct BlobVtable {
    iunknown: [usize; 3],
    pointer: unsafe extern "system" fn(*mut Blob) -> *const u8,
    size: unsafe extern "system" fn(*mut Blob) -> usize,
}

fn compile(src: &[u8], entry: &std::ffi::CStr, target: &std::ffi::CStr) -> Vec<u8> {
    const OPTIMIZATION_LEVEL3: u32 = 1 << 15;
    let (mut code, mut errors) = (null_mut(), null_mut());
    unsafe {
        let bytes = |b: *mut Blob| {
            let v = &*(*b).vtable;
            std::slice::from_raw_parts((v.pointer)(b), (v.size)(b)).to_vec()
        };
        let hr = D3DCompile(
            src.as_ptr().cast(),
            src.len(),
            null_mut(),
            null_mut(),
            null_mut(),
            entry.as_ptr().cast(),
            target.as_ptr().cast(),
            OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            &mut errors,
        );
        if hr < 0 {
            let why = if errors.is_null() { vec![] } else { bytes(errors) };
            panic!("shader: {}", String::from_utf8_lossy(&why));
        }
        bytes(code)
    }
}

// ---------------------------------------------------------------- resources
struct Resource {
    kind: u32,
    id: u32,
    lang: u32,
    data: Vec<u8>,
}

fn resources() -> Vec<Resource> {
    const ICON: u32 = 3;
    const GROUP_ICON: u32 = 14;
    const VERSION: u32 = 16;
    const MANIFEST: u32 = 24;
    let res = |kind, id, data| Resource { kind, id, lang: 0x409, data };
    let ico = fs::read("assets/icon.ico").unwrap();
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut list = vec![];
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let e = &ico[6 + 16 * i..][..16];
        let (len, at) = (u32_at(e, 8), u32_at(e, 12));
        list.push(res(ICON, i as u32 + 1, ico[at..at + len].to_vec()));
        group.extend(&e[..12]); // same entry, with the file offset replaced by the icon's id
        group.extend((i as u16 + 1).to_le_bytes());
    }
    list.push(res(GROUP_ICON, 1, group));
    list.push(res(VERSION, 1, version_info()));
    list.push(res(MANIFEST, 1, fs::read("assets/app.manifest").unwrap()));
    list
}

fn u32_at(d: &[u8], p: usize) -> usize {
    u32::from_le_bytes(d[p..p + 4].try_into().unwrap()) as usize
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn pad4(v: &mut Vec<u8>) {
    v.resize(v.len().next_multiple_of(4), 0);
}

/// One node of the version block: size, value length, text flag, name, value, children.
fn node(name: &str, text: bool, value_len: usize, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0, 0];
    v.extend((value_len as u16).to_le_bytes());
    v.extend((text as u16).to_le_bytes());
    v.extend(wide(name));
    pad4(&mut v);
    v.extend(value);
    for c in children {
        pad4(&mut v);
        v.extend(c);
    }
    let len = v.len() as u16;
    v[..2].copy_from_slice(&len.to_le_bytes());
    v
}

fn version_info() -> Vec<u8> {
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let part = |n: &str| env::var(format!("CARGO_PKG_VERSION_{n}")).unwrap().parse::<u32>().unwrap();
    let (hi, lo) = (part("MAJOR") << 16 | part("MINOR"), part("PATCH") << 16);
    // VS_FIXEDFILEINFO: signature, layout version, file and product version, flags, NT, application
    let fixed = [0xFEEF04BD, 0x10000, hi, lo, hi, lo, 0x3F, 0, 0x40004, 1, 0, 0, 0u32];
    let fixed: Vec<u8> = fixed.iter().flat_map(|v| v.to_le_bytes()).collect();
    let strings: Vec<_> = [
        ("CompanyName", "rezonnnnn"),
        ("FileDescription", "Music Visualizer"),
        ("FileVersion", &version),
        ("InternalName", "music-visualizer"),
        ("LegalCopyright", "MIT licence"),
        ("OriginalFilename", "music-visualizer.exe"),
        ("ProductName", "Music Visualizer"),
        ("ProductVersion", &version),
    ]
    .iter()
    .map(|(k, v)| node(k, true, v.len() + 1, &wide(v), &[]))
    .collect();
    let table = node("040904B0", true, 0, &[], &strings);
    let translation = node("Translation", false, 4, &[0x09, 0x04, 0xB0, 0x04], &[]);
    node(
        "VS_VERSION_INFO",
        false,
        fixed.len(),
        &fixed,
        &[node("StringFileInfo", true, 0, &[], &[table]), node("VarFileInfo", true, 0, &[], &[translation])],
    )
}

/// A COFF object with one .rsrc section: a three-level directory (type, id, language), then the data.
/// `list` must be sorted by type, then id.
fn resource_object(list: &[Resource]) -> Vec<u8> {
    let kinds: Vec<&[Resource]> = list.chunk_by(|a, b| a.kind == b.kind).collect();
    // directory sizes: 16 bytes a header, 8 an entry; every resource also has its own language directory
    let ids_at = 16 + 8 * kinds.len();
    let langs_at = ids_at + 16 * kinds.len() + 8 * list.len();
    let entries_at = langs_at + 24 * list.len();
    let mut data_at = (entries_at + 16 * list.len()).next_multiple_of(8);

    const SUBDIR: u32 = 1 << 31;
    let mut words: Vec<u32> = vec![];
    let header = |words: &mut Vec<u32>, n: usize| words.extend([0, 0, 0, (n as u32) << 16]);
    header(&mut words, kinds.len());
    let mut at = ids_at;
    for k in &kinds {
        words.extend([k[0].kind, at as u32 | SUBDIR]);
        at += 16 + 8 * k.len();
    }
    let mut lang_dir = langs_at;
    for k in &kinds {
        header(&mut words, k.len());
        for r in *k {
            words.extend([r.id, lang_dir as u32 | SUBDIR]);
            lang_dir += 24;
        }
    }
    for (i, r) in list.iter().enumerate() {
        header(&mut words, 1);
        words.extend([r.lang, (entries_at + 16 * i) as u32]);
    }
    let mut data = vec![];
    for r in list {
        words.extend([data_at as u32, r.data.len() as u32, 0, 0]);
        data.extend(&r.data);
        data.resize(data.len().next_multiple_of(8), 0);
        data_at += r.data.len().next_multiple_of(8);
    }
    let mut section: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    section.resize(section.len().next_multiple_of(8), 0);
    section.extend(data);

    let relocs_at = 60 + section.len();
    let symbols_at = relocs_at + 10 * list.len();
    let mut o: Vec<u8> = vec![];
    // file header: x64, one section, one symbol
    o.extend([0x64, 0x86, 1, 0, 0, 0, 0, 0]);
    o.extend((symbols_at as u32).to_le_bytes());
    o.extend([1, 0, 0, 0, 0, 0, 0, 0]);
    // section header: initialised, readable data
    o.extend(b".rsrc\0\0\0");
    for v in [0, 0, section.len() as u32, 60, relocs_at as u32, 0, list.len() as u32, 0x4000_0040] {
        o.extend(v.to_le_bytes());
    }
    o.extend(section);
    for i in 0..list.len() {
        // the address of each data entry is relative to the image, so the linker has to fill it in
        o.extend(((entries_at + 16 * i) as u32).to_le_bytes());
        o.extend([0, 0, 0, 0, 3, 0]); // symbol 0, IMAGE_REL_AMD64_ADDR32NB
    }
    o.extend(b".rsrc\0\0\0");
    o.extend([0, 0, 0, 0, 1, 0, 0, 0, 3, 0]); // value 0, section 1, static
    o.extend(4u32.to_le_bytes()); // empty string table
    o
}
