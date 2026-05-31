fn main() {
    #[cfg(feature = "esp")]
    embuild::espidf::sysenv::output();

    #[cfg(feature = "jc3248")]
    {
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
