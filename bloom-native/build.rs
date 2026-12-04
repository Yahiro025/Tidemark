fn main() {
    println!("cargo:rerun-if-changed=assets/brand/tidemark.rc");
    println!("cargo:rerun-if-changed=assets/brand/tidemark.ico");
    embed_resource::compile_for(
        "assets/brand/tidemark.rc",
        ["bloom-native"],
        embed_resource::NONE,
    )
    .manifest_required()
    .expect("embed the Tidemark application icon");
}
