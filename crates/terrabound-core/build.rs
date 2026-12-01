fn main() {
    println!(
        "cargo:rustc-env=TB_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}
