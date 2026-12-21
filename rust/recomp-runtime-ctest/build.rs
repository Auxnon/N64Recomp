fn main() {
    for file in [
        "c/runtime_reference.cpp",
        "c/save_reference.cpp",
        "c/save_backend.cpp",
        "c/save_prelude.hpp",
        "c/pi_reference.cpp",
        "c/saving_reference.cpp",
        "c/sched_reference.cpp",
        "c/threads_reference.cpp",
        "c/timer_reference.cpp",
        "c/events_reference.cpp",
        "c/cont_reference.cpp",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    println!("cargo:rerun-if-changed=../../include/recomp.h");
    cc::Build::new()
        .cpp(true)
        .file("c/runtime_reference.cpp")
        .file("c/save_reference.cpp")
        .file("c/save_backend.cpp")
        .file("c/pi_reference.cpp")
        .file("c/saving_reference.cpp")
        .file("c/sched_reference.cpp")
        .file("c/threads_reference.cpp")
        .file("c/timer_reference.cpp")
        .file("c/events_reference.cpp")
        .file("c/cont_reference.cpp")
        .flag_if_supported("-std=c++20")
        // As games build the runtime: release, so `assert` compiles out.
        .define("NDEBUG", None)
        .include("../../include")
        .compile("runtime_reference");
}
