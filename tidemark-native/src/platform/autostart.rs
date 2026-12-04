//! The HKCU Run autostart value: read, write, delete, and the one-time rename
//! from the legacy value name.
//!
//! The legacy value name is migrated to `Tidemark` once at boot, and only
//! when the legacy command names the legacy app exe while this process is the
//! installed exe (that decision is
//! [`legacy::autostart_target`]). Tests drive [`migrate`] through an in-memory
//! [`RunKey`], so no test ever opens the registry.

use std::path::Path;

use tidemark_quota::legacy;

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// The three registry operations the autostart migration needs.
pub trait RunKey {
    fn read(&self, name: &str) -> Option<String>;
    fn write(&self, name: &str, value: &str) -> bool;
    fn delete(&self, name: &str) -> bool;
}

/// The real `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` key.
pub struct RegistryRun;

#[cfg(windows)]
impl RunKey for RegistryRun {
    fn read(&self, name: &str) -> Option<String> {
        use windows::core::HSTRING;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ,
        };
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                Some(0),
                KEY_READ,
                &mut hkey,
            )
            .is_err()
            {
                return None;
            }
            let value_name = HSTRING::from(name);
            let mut kind = REG_SZ;
            let mut size = 0u32;
            let mut ok = RegQueryValueExW(
                hkey,
                &value_name,
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            )
            .is_ok()
                && kind == REG_SZ
                && size >= 2;
            let mut bytes = vec![0u8; size as usize];
            if ok {
                ok = RegQueryValueExW(
                    hkey,
                    &value_name,
                    None,
                    Some(&mut kind),
                    Some(bytes.as_mut_ptr()),
                    Some(&mut size),
                )
                .is_ok();
            }
            let _ = RegCloseKey(hkey);
            if !ok {
                return None;
            }
            bytes.truncate(size as usize);
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .take_while(|unit| *unit != 0)
                .collect();
            Some(String::from_utf16_lossy(&units))
        }
    }

    fn write(&self, name: &str, value: &str) -> bool {
        use windows::core::HSTRING;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
            REG_SZ,
        };
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                Some(0),
                KEY_SET_VALUE,
                &mut hkey,
            )
            .is_err()
            {
                return false;
            }
            let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes: Vec<u8> = wide.iter().flat_map(|unit| unit.to_le_bytes()).collect();
            let ok = RegSetValueExW(
                hkey,
                &HSTRING::from(name),
                None,
                REG_SZ,
                Some(bytes.as_slice()),
            )
            .is_ok();
            let _ = RegCloseKey(hkey);
            ok
        }
    }

    fn delete(&self, name: &str) -> bool {
        use windows::core::HSTRING;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        };
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                Some(0),
                KEY_SET_VALUE,
                &mut hkey,
            )
            .is_err()
            {
                return false;
            }
            let ok = RegDeleteValueW(hkey, &HSTRING::from(name)).is_ok();
            let _ = RegCloseKey(hkey);
            ok
        }
    }
}

/// Moves the autostart value from the legacy name to `Tidemark`.
///
/// Returns the new command when it moved. A legacy value that does not point
/// at the legacy app exe, or a process that is not the installed exe, leaves
/// the registry untouched.
pub fn migrate(key: &impl RunKey, current_exe: &Path, local_app_data: &Path) -> Option<String> {
    let legacy_value = key.read(legacy::LEGACY_AUTOSTART_VALUE)?;
    let target = legacy::autostart_target(&legacy_value, current_exe, local_app_data)?;
    if !key.write(legacy::AUTOSTART_VALUE, &target) {
        return None;
    }
    key.delete(legacy::LEGACY_AUTOSTART_VALUE);
    Some(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct FakeRun {
        values: RefCell<BTreeMap<String, String>>,
    }

    impl RunKey for FakeRun {
        fn read(&self, name: &str) -> Option<String> {
            self.values.borrow().get(name).cloned()
        }

        fn write(&self, name: &str, value: &str) -> bool {
            let _ = self
                .values
                .borrow_mut()
                .insert(name.to_string(), value.to_string());
            true
        }

        fn delete(&self, name: &str) -> bool {
            self.values.borrow_mut().remove(name).is_some()
        }
    }

    #[test]
    fn migrate_moves_only_the_installed_app() {
        let local = std::env::temp_dir().join("tidemark-autostart-local");
        let exe = local.join(legacy::INSTALL_DIR).join(legacy::APP_EXE);
        let legacy_cmd = format!(
            "\"{}\" --minimized",
            local
                .join(legacy::LEGACY_APP_DIR)
                .join(legacy::LEGACY_APP_EXE)
                .display()
        );
        let fake = FakeRun::default();
        let _ = fake.values.borrow_mut().insert(
            legacy::LEGACY_AUTOSTART_VALUE.to_string(),
            legacy_cmd.clone(),
        );
        assert!(migrate(&fake, &exe, &local).is_some());
        assert!(fake
            .values
            .borrow()
            .get(legacy::LEGACY_AUTOSTART_VALUE)
            .is_none());
        assert!(fake.values.borrow().get(legacy::AUTOSTART_VALUE).is_some());

        // Any other exe path leaves the legacy value alone.
        let other_exe = local.join("elsewhere").join(legacy::APP_EXE);
        let fake = FakeRun::default();
        let _ = fake
            .values
            .borrow_mut()
            .insert(legacy::LEGACY_AUTOSTART_VALUE.to_string(), legacy_cmd);
        assert_eq!(migrate(&fake, &other_exe, &local), None);
        assert!(fake
            .values
            .borrow()
            .get(legacy::LEGACY_AUTOSTART_VALUE)
            .is_some());
    }
}
