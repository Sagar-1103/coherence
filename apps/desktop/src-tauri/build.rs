use std::env;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

fn generate_standby_logo_header(manifest_dir: &Path, out_dir: &Path) {
    let logo_path = manifest_dir.join("../public/coherence-logo.png");
    println!("cargo:rerun-if-changed={}", logo_path.display());

    let file = File::open(&logo_path).expect("failed to open ../public/coherence-logo.png");
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().expect("failed to read PNG header");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("PNG buffer size")];
    let info = reader.next_frame(&mut buf).expect("failed to decode PNG frame");
    let pixels = &buf[..info.buffer_size()];
    let sw = info.width as usize;
    let sh = info.height as usize;

    let mut mask_src = vec![0u8; sw * sh];
    let bpp = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Grayscale => 1,
        other => panic!("Unexpected decoded PNG color type: {:?}", other),
    };

    for i in 0..(sw * sh) {
        let p = &pixels[i * bpp..(i + 1) * bpp];
        let (luma, alpha) = match bpp {
            4 => (((p[0] as u32) * 77 + (p[1] as u32) * 150 + (p[2] as u32) * 29) >> 8, p[3] as u32),
            3 => (((p[0] as u32) * 77 + (p[1] as u32) * 150 + (p[2] as u32) * 29) >> 8, 255),
            2 => (p[0] as u32, p[1] as u32),
            1 => (p[0] as u32, 255),
            _ => unreachable!(),
        };
        let cov = ((255 - luma.min(255)) * alpha) / 255;
        mask_src[i] = cov.min(255) as u8;
    }

    // Box-filter downscale to a crisp 128x128 anti-aliased alpha mask.
    const LOGO_SIZE: usize = 128;
    let mut mask_out = vec![0u8; LOGO_SIZE * LOGO_SIZE];
    for dy in 0..LOGO_SIZE {
        let sy0 = (dy * sh) / LOGO_SIZE;
        let sy1 = (((dy + 1) * sh) / LOGO_SIZE).max(sy0 + 1).min(sh);
        for dx in 0..LOGO_SIZE {
            let sx0 = (dx * sw) / LOGO_SIZE;
            let sx1 = (((dx + 1) * sw) / LOGO_SIZE).max(sx0 + 1).min(sw);
            let mut sum = 0u32;
            let mut count = 0u32;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    sum += mask_src[sy * sw + sx] as u32;
                    count += 1;
                }
            }
            mask_out[dy * LOGO_SIZE + dx] = (sum / count.max(1)).min(255) as u8;
        }
    }

    let header_path = out_dir.join("coherence_logo_data.h");
    let mut out = File::create(&header_path).expect("failed to create coherence_logo_data.h");
    writeln!(out, "#pragma once").unwrap();
    writeln!(out, "#include <cstdint>").unwrap();
    writeln!(out, "constexpr int kCoherenceLogoSize = {};", LOGO_SIZE).unwrap();
    writeln!(out, "constexpr uint8_t kCoherenceLogoMask[{} * {}] = {{", LOGO_SIZE, LOGO_SIZE).unwrap();
    for row in mask_out.chunks(16) {
        write!(out, "    ").unwrap();
        for b in row {
            write!(out, "{},", b).unwrap();
        }
        writeln!(out).unwrap();
    }
    writeln!(out, "}};").unwrap();
}

fn compile_windows_vcam() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let vcam_dir = manifest_dir.join("../../../drivers/windows-vcam");
    let cpp_path = vcam_dir.join("coherence_vcam.cpp");
    let def_path = vcam_dir.join("coherence_vcam.def");
    let mf_cpp_path = vcam_dir.join("coherence_vcam_mf.cpp");
    let mf_def_path = vcam_dir.join("coherence_vcam_mf.def");

    println!("cargo:rerun-if-changed={}", cpp_path.display());
    println!("cargo:rerun-if-changed={}", def_path.display());
    println!("cargo:rerun-if-changed={}", mf_cpp_path.display());
    println!("cargo:rerun-if-changed={}", mf_def_path.display());

    let target = env::var("TARGET").unwrap_or_else(|_| "x86_64-pc-windows-msvc".to_string());
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    generate_standby_logo_header(&manifest_dir, &out_dir);

    let obj_path = out_dir.join("coherence_vcam.obj");
    let dll_path = out_dir.join("coherence_vcam.dll");

    let cl = cc::windows_registry::find_tool(&target, "cl.exe")
        .expect("MSVC cl.exe not found (Visual Studio C++ build tools + Windows SDK required to build coherence_vcam.dll)");

    let mut cmd = cl.to_command();
    cmd.arg("/nologo")
        .arg("/std:c++17")
        .arg("/LD")
        .arg("/EHsc")
        .arg("/O2")
        .arg("/W3")
        .arg("/DUNICODE")
        .arg("/D_UNICODE")
        .arg("/D_CRT_SECURE_NO_WARNINGS")
        .arg(format!("/I{}", out_dir.display()))
        .arg(&cpp_path)
        .arg(format!("/Fo:{}", obj_path.display()))
        .arg(format!("/Fe:{}", dll_path.display()))
        .arg("/link")
        .arg(format!("/DEF:{}", def_path.display()))
        .arg("strmiids.lib")
        .arg("ole32.lib")
        .arg("oleaut32.lib")
        .arg("advapi32.lib")
        .arg("uuid.lib")
        .arg("user32.lib");

    let output = cmd.output().expect("failed to execute cl.exe for coherence_vcam.dll");
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "Failed to build coherence_vcam.dll (exit {:?}):\n{}\n{}",
            output.status.code(),
            stdout,
            stderr
        );
    }

    let mf_obj_path = out_dir.join("coherence_vcam_mf.obj");
    let mf_dll_path = out_dir.join("coherence_vcam_mf.dll");
    let mut mf_cmd = cl.to_command();
    mf_cmd
        .arg("/nologo")
        .arg("/std:c++17")
        .arg("/LD")
        .arg("/EHsc")
        .arg("/O2")
        .arg("/W3")
        .arg("/DUNICODE")
        .arg("/D_UNICODE")
        .arg("/D_CRT_SECURE_NO_WARNINGS")
        .arg(format!("/I{}", out_dir.display()))
        .arg(&mf_cpp_path)
        .arg(format!("/Fo:{}", mf_obj_path.display()))
        .arg(format!("/Fe:{}", mf_dll_path.display()))
        .arg("/link")
        .arg(format!("/DEF:{}", mf_def_path.display()))
        .arg("mfplat.lib")
        .arg("mfuuid.lib")
        .arg("mf.lib")
        .arg("ole32.lib")
        .arg("oleaut32.lib")
        .arg("advapi32.lib")
        .arg("uuid.lib")
        .arg("user32.lib");

    let mf_out = mf_cmd.output().expect("failed to execute cl.exe for coherence_vcam_mf.dll");
    if !mf_out.status.success() {
        let stdout = String::from_utf8_lossy(&mf_out.stdout);
        let stderr = String::from_utf8_lossy(&mf_out.stderr);
        panic!(
            "Failed to build coherence_vcam_mf.dll (exit {:?}):\n{}\n{}",
            mf_out.status.code(),
            stdout,
            stderr
        );
    }

    if let Some(profile_dir) = out_dir.ancestors().nth(3) {
        let target_dll = Path::new(profile_dir).join("coherence_vcam.dll");
        let _ = std::fs::copy(&dll_path, target_dll);
        let target_mf_dll = Path::new(profile_dir).join("coherence_vcam_mf.dll");
        let _ = std::fs::copy(&mf_dll_path, target_mf_dll);
    }
}

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        compile_windows_vcam();
    }
    tauri_build::build()
}
