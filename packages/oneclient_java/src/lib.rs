//! [`JavaService`] takes a [`JavaStore`] rather than a database handle so this
//! crate has no schema dependency

mod checker;
mod data;
mod error;
mod install;
mod locate;
mod platform;
mod resolve;
mod service;
mod store;
mod switchable;

pub mod vendors;

pub use checker::{JavaCheckInfo, check_java_runtime};
pub use data::{JavaPackage, JavaRuntime, PackageArchive, java_executable_relative_path};
pub use error::{JavaError, JavaResult};
pub use install::{install_package, is_launcher_managed};
pub use locate::{LocatedJava, best_for_major, locate_java};
pub use platform::{
    HostArch, HostOs, HostTarget, legacy_gl_executable, set_gpu_preference, wrong_arch_for_game,
};
pub use service::{
    AvailableJava, INSTALLABLE_MAJORS, JAVA_CHOICE_DOWNLOAD, JAVA_CHOICE_FOLDER, JAVA_VENDOR_HINT,
    JavaService, LEGACY_MACOS_CHOICE_DOWNGRADE, LEGACY_MACOS_CHOICE_KEEP, LEGACY_MACOS_MAX_MAJOR,
};
pub use store::{JavaStore, MemoryJavaStore, StoreError, StoreResult};
pub use switchable::{forget_switchable_gpu, switchable_gpu_executable};
pub use vendors::JavaVendor;
