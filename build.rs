fn main() {
    #[cfg(feature = "esp")]
    embuild::espidf::sysenv::output();

    #[cfg(feature = "jc3248")]
    {
        // `.cargo/config.toml` hardcodes build.target = xtensa-esp32-espidf, so
        // `cargo build --features jc3248` without an explicit --target quietly
        // produced a flashable ESP32 image containing the AXS15231B driver and
        // the S3-only pin map (GPIO 45/47/48). On boot spi_bus_initialize
        // rejects PIN_QSPI_CLK = 47 and the .expect panics into a reboot loop
        // with the MOSFET never configured — i.e. floating, which the acceptor
        // module reads as ACCEPT.
        let target = std::env::var("TARGET").unwrap_or_default();
        assert!(
            target.starts_with("xtensa-esp32s3"),
            "the `jc3248` feature targets the ESP32-S3; build with \
             --target xtensa-esp32s3-espidf (got {target:?})"
        );

        // Embed images as pre-decoded textures at build time (the
        // software-renderer path). This keeps the runtime PNG/image decoder out
        // of the firmware: the generated code emits ready-to-blit pixel data
        // instead of calling `load_image_from_embedded_data`, which is gated
        // behind Slint's `image-decoders` feature (not enabled for this build).
        let config = slint_build::CompilerConfiguration::new()
            .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer);
        slint_build::compile_with_config("ui/atm.slint", config)
            .expect("Failed to compile ui/atm.slint");
    }
}
