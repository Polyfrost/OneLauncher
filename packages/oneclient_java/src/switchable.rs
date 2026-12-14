//! AMD switchable graphics (PowerXpress) picks the GPU for an OpenGL program from the
//! driver's own application profile and ignores the Windows per-app GPU preference.
//! The driver looks the profile up by executable file name only, so each preference
//! launches through its own copy of the java stub: the profile then never reaches
//! other Java programs, nor a running instance that asked for the other GPU.

use std::path::{Path, PathBuf};

#[cfg(any(windows, test))]
const POWER_SAVING: u8 = 1;
#[cfg(any(windows, test))]
const HIGH_PERFORMANCE: u8 = 2;
#[cfg(any(windows, test))]
const PREFERENCES: [u8; 2] = [POWER_SAVING, HIGH_PERFORMANCE];

/// Windows `GpuPreference` values match the driver's `PXGPUAffinity` values
#[cfg(any(windows, test))]
fn profile_name(preference: u8) -> Option<&'static str> {
    match preference {
        POWER_SAVING => Some("OneClientPowerSaving"),
        HIGH_PERFORMANCE => Some("OneClientHighPerformance"),
        _ => None,
    }
}

#[cfg(any(windows, test))]
fn copy_name(exe: &str, preference: u8) -> Option<String> {
    let suffix = match preference {
        POWER_SAVING => "igpu",
        HIGH_PERFORMANCE => "dgpu",
        _ => return None,
    };
    let stem = exe.strip_suffix(".exe").unwrap_or(exe);
    Some(format!("{stem}-oneclient-{suffix}.exe"))
}

#[cfg(any(windows, test))]
pub(crate) fn copy_names(exe: &str) -> impl Iterator<Item = String> {
    PREFERENCES
        .into_iter()
        .filter_map(move |preference| copy_name(exe, preference))
}

/// ADL `DATATYPES` to the `ADLProfilePropertyType` that `Profile_Create` expects
#[cfg(any(windows, test))]
fn property_type(data_type: i32) -> Option<i32> {
    match data_type {
        3 => Some(2),
        5 => Some(4),
        _ => None,
    }
}

#[cfg(windows)]
pub async fn switchable_gpu_executable(exe: &Path, preference: u8) -> PathBuf {
    let original = exe.to_path_buf();
    let Some(name) = exe
        .file_name()
        .and_then(|name| copy_name(&name.to_string_lossy(), preference))
    else {
        return original;
    };
    let Some(profile) = profile_name(preference) else {
        return original;
    };

    if !adl::available() {
        tracing::info!("AMD switchable graphics profile skipped: no AMD display driver");
        return original;
    }

    let copy = exe.with_file_name(&name);
    if let Err(err) = crate::platform::refresh_copy(exe, &copy, Some).await {
        tracing::warn!(%err, path = %copy.display(), "AMD switchable graphics profile skipped: could not copy the java executable");
        return original;
    }

    let assigned = tokio::task::spawn_blocking({
        let name = name.clone();
        move || adl::assign(&name, profile, preference)
    })
    .await;

    match assigned {
        Ok(Ok(())) => {
            tracing::info!(
                exe = name,
                profile,
                affinity = preference,
                "applied AMD switchable graphics profile"
            );
            crate::platform::register_gpu_preference(vec![copy.clone()], preference).await;
            copy
        }
        Ok(Err(reason)) => {
            tracing::info!(exe = name, %reason, "AMD switchable graphics profile skipped");
            original
        }
        Err(err) => {
            tracing::warn!(%err, "AMD switchable graphics profile skipped");
            original
        }
    }
}

#[cfg(windows)]
pub async fn forget_switchable_gpu(exe: &Path) {
    let Some(file_name) = exe.file_name() else {
        return;
    };

    let names: Vec<String> = copy_names(&file_name.to_string_lossy()).collect();
    let mut copies = Vec::new();
    for name in names {
        let path = exe.with_file_name(&name);
        if polyio::try_exists(&path).await.unwrap_or(false) {
            copies.push((name, path));
        }
    }
    if copies.is_empty() {
        return;
    }

    if adl::available() {
        let names: Vec<String> = copies.iter().map(|(name, _)| name.clone()).collect();
        let _ = tokio::task::spawn_blocking(move || {
            for name in &names {
                adl::unassign(name);
            }
        })
        .await;
    }

    crate::platform::unregister_gpu_preference(
        copies.iter().map(|(_, path)| path.clone()).collect(),
    )
    .await;
    for (name, path) in copies {
        // Fails while an instance still runs from the copy, the next launch retries
        if polyio::remove_file(&path).await.is_ok() {
            tracing::info!(exe = name, "removed AMD switchable graphics profile");
        }
    }
}

#[cfg(not(windows))]
pub async fn switchable_gpu_executable(exe: &Path, _preference: u8) -> PathBuf {
    exe.to_path_buf()
}

#[cfg(not(windows))]
pub async fn forget_switchable_gpu(_exe: &Path) {}

/// Bindings for `atiadlxx.dll`, checked against the ADL SDK headers
/// (`adl_structures.h`, `adl_defines.h`, `appprofiles.h`)
#[cfg(windows)]
mod adl {
    use std::ffi::{CStr, c_void};
    use std::iter::once;
    use std::mem::transmute;
    use std::ptr::{null, null_mut};
    use std::sync::{Mutex, OnceLock, PoisonError};

    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapAlloc};

    use super::property_type;

    const AREA: &str = "PXDynamic";
    const PROPERTY: &str = "PXGPUAffinity";
    const ADL_OK: i32 = 0;

    type Proc = unsafe extern "system" fn() -> isize;
    type Context = *mut c_void;
    type MallocCallback = unsafe extern "system" fn(i32) -> *mut c_void;

    #[repr(C)]
    struct PropertyRecordCreate {
        name: *const u16,
        property_type: i32,
        value: *const u16,
    }

    type ControlCreate = unsafe extern "C" fn(MallocCallback, i32, *mut Context) -> i32;
    type ControlDestroy = unsafe extern "C" fn(Context) -> i32;
    type PropertyTypeGet = unsafe extern "C" fn(Context, *const u16, *const u16, *mut i32) -> i32;
    type ProfileCreate = unsafe extern "C" fn(
        Context,
        *const u16,
        *const u16,
        i32,
        *const PropertyRecordCreate,
    ) -> i32;
    type ApplicationAssign = unsafe extern "C" fn(
        Context,
        *const u16,
        *const u16,
        *const u16,
        *const u16,
        *const u16,
        *const u16,
    ) -> i32;
    type ApplicationRemove =
        unsafe extern "C" fn(Context, *const u16, *const u16, *const u16, *const u16) -> i32;

    struct Adl {
        create: ControlCreate,
        destroy: ControlDestroy,
        property_type_get: PropertyTypeGet,
        profile_create: ProfileCreate,
        assign: ApplicationAssign,
        remove: ApplicationRemove,
    }

    unsafe extern "system" fn alloc(size: i32) -> *mut c_void {
        unsafe { HeapAlloc(GetProcessHeap(), 0, usize::try_from(size).unwrap_or(0)) }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(once(0)).collect()
    }

    fn load() -> Option<Adl> {
        let dll = wide("atiadlxx.dll");
        // The library stays loaded for the life of the launcher
        let module =
            unsafe { LoadLibraryExW(dll.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            return None;
        }
        let symbol = |name: &CStr| unsafe { GetProcAddress(module, name.as_ptr().cast()) };
        unsafe {
            Some(Adl {
                create: transmute::<Proc, ControlCreate>(symbol(c"ADL2_Main_Control_Create")?),
                destroy: transmute::<Proc, ControlDestroy>(symbol(c"ADL2_Main_Control_Destroy")?),
                property_type_get: transmute::<Proc, PropertyTypeGet>(symbol(
                    c"ADL2_ApplicationProfiles_PropertyType_Get",
                )?),
                profile_create: transmute::<Proc, ProfileCreate>(symbol(
                    c"ADL2_ApplicationProfiles_Profile_Create",
                )?),
                assign: transmute::<Proc, ApplicationAssign>(symbol(
                    c"ADL2_ApplicationProfiles_ProfileApplicationX2_Assign",
                )?),
                remove: transmute::<Proc, ApplicationRemove>(symbol(
                    c"ADL2_ApplicationProfiles_RemoveApplication",
                )?),
            })
        }
    }

    fn library() -> Option<&'static Adl> {
        static ADL: OnceLock<Option<Adl>> = OnceLock::new();
        ADL.get_or_init(load).as_ref()
    }

    pub fn available() -> bool {
        library().is_some()
    }

    fn with_context<T>(run: impl FnOnce(&Adl, Context) -> Result<T, String>) -> Result<T, String> {
        static LOCK: Mutex<()> = Mutex::new(());

        let adl = library().ok_or("no AMD display driver")?;
        let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let mut context: Context = null_mut();
        let created = unsafe { (adl.create)(alloc, 1, &raw mut context) };
        if created != ADL_OK || context.is_null() {
            return Err(format!("ADL2_Main_Control_Create returned {created}"));
        }
        let result = run(adl, context);
        unsafe { (adl.destroy)(context) };
        result
    }

    pub fn assign(exe: &str, profile: &str, affinity: u8) -> Result<(), String> {
        let area = wide(AREA);
        let property = wide(PROPERTY);
        let exe = wide(exe);
        let profile = wide(profile);
        let value = wide(&affinity.to_string());

        with_context(|adl, context| unsafe {
            let mut data_type = 0;
            let found = (adl.property_type_get)(
                context,
                area.as_ptr(),
                property.as_ptr(),
                &raw mut data_type,
            );
            if found != ADL_OK {
                return Err(format!(
                    "driver has no {AREA} {PROPERTY} property ({found})"
                ));
            }
            let property_type = property_type(data_type)
                .ok_or_else(|| format!("unexpected {PROPERTY} data type {data_type}"))?;

            let record = PropertyRecordCreate {
                name: property.as_ptr(),
                property_type,
                value: value.as_ptr(),
            };
            // Fails when the profile already exists from an earlier launch, which is fine
            let created = (adl.profile_create)(
                context,
                area.as_ptr(),
                profile.as_ptr(),
                1,
                &raw const record,
            );

            let _ = (adl.remove)(context, exe.as_ptr(), null(), null(), area.as_ptr());
            let assigned = (adl.assign)(
                context,
                exe.as_ptr(),
                null(),
                null(),
                null(),
                area.as_ptr(),
                profile.as_ptr(),
            );
            if assigned == ADL_OK {
                Ok(())
            } else {
                Err(format!(
                    "ADL2_ApplicationProfiles_ProfileApplicationX2_Assign returned {assigned}, Profile_Create returned {created}"
                ))
            }
        })
    }

    pub fn unassign(exe: &str) {
        let area = wide(AREA);
        let exe = wide(exe);
        let _ = with_context(|adl, context| {
            unsafe { (adl.remove)(context, exe.as_ptr(), null(), null(), area.as_ptr()) };
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_preference_gets_its_own_copy() {
        assert_eq!(
            copy_name("javaw.exe", POWER_SAVING).as_deref(),
            Some("javaw-oneclient-igpu.exe")
        );
        assert_eq!(
            copy_name("javaw-legacygl.exe", HIGH_PERFORMANCE).as_deref(),
            Some("javaw-legacygl-oneclient-dgpu.exe")
        );
        assert_eq!(copy_name("javaw.exe", 0), None);
        assert_eq!(
            copy_names("java.exe").collect::<Vec<_>>(),
            ["java-oneclient-igpu.exe", "java-oneclient-dgpu.exe"]
        );
    }

    #[test]
    fn only_known_preferences_have_a_profile() {
        assert_eq!(profile_name(POWER_SAVING), Some("OneClientPowerSaving"));
        assert_eq!(
            profile_name(HIGH_PERFORMANCE),
            Some("OneClientHighPerformance")
        );
        assert_eq!(profile_name(3), None);
    }

    #[test]
    fn maps_adl_data_types_to_property_types() {
        assert_eq!(property_type(3), Some(2));
        assert_eq!(property_type(5), Some(4));
        assert_eq!(property_type(0), None);
        assert_eq!(property_type(6), None);
    }
}
