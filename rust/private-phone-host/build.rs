//! Generate the shared phone records from one installed SDK.

use std::{env, path::PathBuf};

fn main() {
    let path = |var, default: &str| {
        println!("cargo:rerun-if-env-changed={var}");
        env::var(var).unwrap_or_else(|_| default.into())
    };
    let root = PathBuf::from(path("RPTADV_PHONE_INCLUDE", "/usr/include"));
    let product = root.join("rptadv_product.h");
    let jitter = root.join("rpt_advanced/jitter/rptadv_jitter_adapter.h");
    let iax = path("RPTADV_IAX2_INCLUDE", "/usr/include/rptadv_iax2");
    let bindings = bindgen::Builder::default()
        .header(product.to_str().expect("UTF-8 product header path"))
        .header(format!("{iax}/rptadv_iax2_client.h"))
        .header(jitter.to_str().expect("UTF-8 jitter header path"))
        .allowlist_type("rptadv_iax2_.*")
        .allowlist_var("RPTADV_IAX2_SERVICE_ONLY")
        .allowlist_var("RPTADV_(PRODUCT|HOST|JITTER)_ABI_VERSION")
        .clang_arg(format!("-I{}", path("RPTADV_CODEC_INCLUDE", "/usr/include/rptadv-codec")))
        .clang_arg(format!("-I{}", path("URP_PRODUCT_INCLUDE", "/usr/include")))
        .allowlist_type("rptadv_(incoming_peer_v1|peer_info_v1|phone_.*|media_clock_reader_v1|jitter_descriptor_v1|peer_(source_.*|bytes_v1)|source_birth_v1|codec_encode_result_v1)")
        .layout_tests(false)
        .generate_comments(false)
        .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()))
        .generate()
        .expect("generate the native private call records");
    bindings
        .write_to_file(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("abi.rs"))
        .unwrap();
}
