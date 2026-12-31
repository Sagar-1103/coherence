fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=native/win_mf_decoder.cpp");
        println!("cargo:rerun-if-changed=native/win_wasapi_audio.cpp");
        cc::Build::new()
            .cpp(true)
            .file("native/win_mf_decoder.cpp")
            .file("native/win_wasapi_audio.cpp")
            .flag_if_supported("/std:c++17")
            .flag_if_supported("/EHsc")
            .flag_if_supported("/O2")
            .define("UNICODE", None)
            .define("_UNICODE", None)
            .compile("coherence_win_mf_decoder");

        for lib in [
            "mfplat",
            "mfuuid",
            "mf",
            "d3d11",
            "dxgi",
            "ole32",
            "oleaut32",
            "strmiids",
            "wmcodecdspuuid",
            "uuid",
        ] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
