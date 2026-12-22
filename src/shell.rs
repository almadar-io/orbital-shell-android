//! What the native GPU project writer shares: copying the template, filling its placeholders, the SDK path.

use orbital_core_base::shell::ShellError;
use std::path::Path;

/// Write `local.properties` with `sdk.dir` from `ANDROID_HOME`, falling back
/// to `ANDROID_SDK_ROOT`; skipped silently when neither is set.
pub(crate) fn write_local_properties(target_dir: &Path) -> Result<(), ShellError> {
    let Some((name, dir)) = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .into_iter()
        .find_map(|name| std::env::var_os(name).map(|dir| (name, dir)))
    else {
        return Ok(());
    };
    let sdk_dir = dir
        .into_string()
        .map_err(|_| ShellError::Template(format!("{name} is not valid UTF-8")))?;
    std::fs::write(
        target_dir.join("local.properties"),
        format!("sdk.dir={}\n", sdk_dir),
    )?;
    Ok(())
}

pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), ShellError> {
    orbital_core_base::shell::copy_dir_skipping(src, dst, &["generated", "build", ".gradle", ".git", "local.properties"])
}

pub(crate) fn replace_placeholders_in_dir(
    dir: &Path,
    replacements: &std::collections::HashMap<&str, String>,
) -> Result<(), ShellError> {
    orbital_core_base::shell::replace_placeholders_in_dir(dir, replacements, &["kt", "kts", "java", "xml", "properties", "md", "txt", "gradle"])
}

pub(crate) fn to_package_name(s: &str) -> String {
    s.to_lowercase()
        .replace(['-', ' '], "_")
        .replace(|c: char| !c.is_alphanumeric() && c != '_', "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_template_copy_leaves_out_gradle_build_output_and_local_properties() {
        let src = unique_temp_dir("copy_src");
        let out = unique_temp_dir("copy_out");
        std::fs::create_dir_all(src.join(".gradle")).unwrap();
        std::fs::create_dir_all(src.join("app")).unwrap();
        std::fs::write(src.join(".gradle/cache"), "x").unwrap();
        std::fs::write(src.join("local.properties"), "sdk.dir=/x").unwrap();
        std::fs::write(src.join("app/Main.kt"), "package {{APP_PACKAGE}}").unwrap();
        copy_dir_recursive(&src, &out).unwrap();
        assert!(!out.join(".gradle").exists() && !out.join("local.properties").exists());
        let replacements = std::collections::HashMap::from([("{{APP_PACKAGE}}", "com.demo".to_string())]);
        replace_placeholders_in_dir(&out, &replacements).unwrap();
        assert_eq!(std::fs::read_to_string(out.join("app/Main.kt")).unwrap(), "package com.demo");
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn test_to_package_name() {
        assert_eq!(to_package_name("My-App"), "my_app");
        assert_eq!(to_package_name("hello world"), "hello_world");
    }

    // `ANDROID_HOME` / `ANDROID_SDK_ROOT` / `ORBITAL_NATIVE_LIB_DIR` are
    // process-global; this lock serializes the tests below so they don't
    // stomp each other when the test harness runs them on parallel threads.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "orbital_android_shell_test_{label}_{}_{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn local_properties_written_from_android_home() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var("ANDROID_HOME").ok();
        let prev_sdk = std::env::var("ANDROID_SDK_ROOT").ok();
        std::env::remove_var("ANDROID_SDK_ROOT");
        std::env::set_var("ANDROID_HOME", "/fake/sdk/path");

        let target = unique_temp_dir("local_properties");
        std::fs::create_dir_all(&target).unwrap();
        let result = write_local_properties(&target);

        match prev_home {
            Some(v) => std::env::set_var("ANDROID_HOME", v),
            None => std::env::remove_var("ANDROID_HOME"),
        }
        match prev_sdk {
            Some(v) => std::env::set_var("ANDROID_SDK_ROOT", v),
            None => std::env::remove_var("ANDROID_SDK_ROOT"),
        }

        result.expect("write_local_properties should succeed when ANDROID_HOME is set");
        let contents = std::fs::read_to_string(target.join("local.properties")).unwrap();
        assert_eq!(contents, "sdk.dir=/fake/sdk/path\n");
        std::fs::remove_dir_all(&target).ok();
    }

    #[cfg(unix)]
    #[test]
    fn an_sdk_path_that_is_not_utf8_is_an_error_not_an_unset_variable() {
        use std::os::unix::ffi::OsStrExt;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var_os("ANDROID_HOME");
        std::env::set_var("ANDROID_HOME", std::ffi::OsStr::from_bytes(b"/sdk/\xff"));

        let target = unique_temp_dir("local_properties_bad_utf8");
        std::fs::create_dir_all(&target).unwrap();
        let result = write_local_properties(&target);

        match prev_home {
            Some(v) => std::env::set_var("ANDROID_HOME", v),
            None => std::env::remove_var("ANDROID_HOME"),
        }

        assert!(result.unwrap_err().to_string().contains("ANDROID_HOME"));
        assert!(!target.join("local.properties").exists());
        std::fs::remove_dir_all(&target).ok();
    }

    #[test]
    fn local_properties_skipped_when_no_sdk_env() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var("ANDROID_HOME").ok();
        let prev_sdk = std::env::var("ANDROID_SDK_ROOT").ok();
        std::env::remove_var("ANDROID_HOME");
        std::env::remove_var("ANDROID_SDK_ROOT");

        let target = unique_temp_dir("local_properties_skip");
        std::fs::create_dir_all(&target).unwrap();
        let result = write_local_properties(&target);

        if let Some(v) = prev_home {
            std::env::set_var("ANDROID_HOME", v);
        }
        if let Some(v) = prev_sdk {
            std::env::set_var("ANDROID_SDK_ROOT", v);
        }

        result.expect("write_local_properties should not error when neither var is set");
        assert!(!target.join("local.properties").exists());
        std::fs::remove_dir_all(&target).ok();
    }
}
