use orbital_core_base::generate::{Backend, GeneratedFile, GeneratedOutput};
use orbital_core_base::ir::OirModule;
use orbital_core_base::schema::OrbitalSchema;
use orbital_core_base::shell::{Shell, ShellError};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeGpuContract {
    contract_version: u32,
    abi: String,
    library: String,
    min_api: u32,
    production_feature_set: String,
    research_feature_set: String,
}

fn native_gpu_contract() -> NativeGpuContract {
    serde_json::from_str(include_str!("../renderers/native/contract.json"))
        .expect("the bundled native GPU contract must be valid")
}

pub struct NativeGpuShell {
    template: PathBuf,
    bundle: PathBuf,
    research: bool,
}

/// The release gate's check: the staged bundle must pass the same verification the shell runs at generate time.
pub fn verify_bundle(bundle: &Path) -> Result<(), ShellError> {
    NativeGpuShell { template: PathBuf::new(), bundle: bundle.to_path_buf(), research: false }
        .verified_library()
        .map(|_| ())
}

impl NativeGpuShell {
    pub fn new() -> Result<Self, ShellError> {
        let research = match std::env::var("ORBITAL_NATIVE_GPU_RESEARCH") {
            Ok(value) if value == "1" => true,
            Ok(_) => {
                return Err(ShellError::Template(
                    "ORBITAL_NATIVE_GPU_RESEARCH must be 1 when set".into(),
                ))
            }
            Err(std::env::VarError::NotPresent) => false,
            Err(error) => return Err(ShellError::Template(error.to_string())),
        };
        if let Some(bundle) = std::env::var_os("ORBITAL_NATIVE_GPU_LIB_DIR") {
            return Ok(Self {
                template: Path::new(env!("CARGO_MANIFEST_DIR")).join("renderers/native/template"),
                bundle: PathBuf::from(bundle),
                research,
            });
        }
        Self::from_executable(&std::env::current_exe()?, research)
    }

    /// The platform package holds the binary and templates; the library ships once, in the sibling meta package.
    fn from_executable(executable: &Path, research: bool) -> Result<Self, ShellError> {
        let package = executable.parent().and_then(Path::parent).ok_or_else(|| {
            ShellError::NotFound(format!(
                "native GPU shell package beside {}",
                executable.display()
            ))
        })?;
        let mut shell = Self::from_package_root(package);
        shell.bundle = package
            .parent()
            .ok_or_else(|| {
                ShellError::NotFound(format!(
                    "the orb-shell-android package beside {}",
                    package.display()
                ))
            })?
            .join("orb-shell-android/native-gpu/android");
        shell.research = research;
        Ok(shell)
    }

    fn from_package_root(package: &Path) -> Self {
        Self {
            template: package.join("templates/android-native-gpu"),
            bundle: package.join("native-gpu/android"),
            research: false,
        }
    }

    fn verified_library(&self) -> Result<PathBuf, ShellError> {
        let contract = native_gpu_contract();
        let feature_set = if self.research {
            &contract.research_feature_set
        } else {
            &contract.production_feature_set
        };
        let expected = orbital_core_base::native_bundle::NativeBundleExpectation {
            contract_version: contract.contract_version,
            shell_version: env!("CARGO_PKG_VERSION"),
            feature_set,
            library: &contract.library,
            targets: &[contract.abi.as_str()],
        };
        let arm64_elf = |h: &[u8]| {
            h.len() >= 20 && &h[..6] == b"\x7fELF\x02\x01" && u16::from_le_bytes([h[18], h[19]]) == 183
        };
        let mut libraries = orbital_core_base::native_bundle::verified_libraries(&self.bundle, &expected, arm64_elf)
            .map_err(|e| ShellError::Template(e.to_string()))?;
        Ok(libraries.remove(0).1)
    }
}

impl Shell for NativeGpuShell {
    fn name(&self) -> &'static str {
        "android-native-gpu"
    }
    fn description(&self) -> &'static str {
        "Android GameActivity with the shared Dioxus native GPU renderer"
    }
    fn extensions(&self) -> &[&'static str] {
        &["java"]
    }
    fn template_path(&self) -> &Path {
        &self.template
    }
    fn generated_dir(&self) -> &str {
        "app/src/main/assets"
    }
    fn build_command(&self) -> &str {
        "./gradlew assembleRelease"
    }
    fn dev_command(&self) -> &str {
        "./gradlew installDebug"
    }
    fn test_command(&self) -> &str {
        "./gradlew test"
    }

    fn validate_structure(&self, output: &Path) -> Result<(), ShellError> {
        for file in [
            "settings.gradle.kts",
            "app/build.gradle.kts",
            "app/src/main/AndroidManifest.xml",
        ] {
            if !output.join(file).is_file() {
                return Err(ShellError::InvalidStructure {
                    path: output.join(file),
                    message: format!("Missing required file: {file}"),
                });
            }
        }
        Ok(())
    }

    fn copy_template(&self, output: &Path) -> Result<(), ShellError> {
        if !self.template.is_dir() {
            return Err(ShellError::NotFound(self.template.display().to_string()));
        }
        crate::shell::copy_dir_recursive(&self.template, output)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = output.join("gradlew");
            let mut permissions = std::fs::metadata(&file)?.permissions();
            permissions.set_mode(permissions.mode() | 0o111);
            std::fs::set_permissions(file, permissions)?;
        }
        Ok(())
    }

    fn init_project(&self, output: &Path, project_name: &str) -> Result<(), ShellError> {
        let library = self.verified_library()?;
        let contract = native_gpu_contract();
        self.copy_template(output)?;
        let package = format!("io.almadar.{}", crate::shell::to_package_name(project_name));
        let replacements = std::collections::HashMap::from([
            ("{{APP_PACKAGE}}", package),
            ("{{APP_TITLE}}", project_name.to_string()),
            ("{{NATIVE_GPU_MIN_API}}", contract.min_api.to_string()),
        ]);
        crate::shell::replace_placeholders_in_dir(output, &replacements)?;
        crate::shell::write_local_properties(output)?;

        let destination = output.join("app/src/main/jniLibs").join(&contract.abi);
        std::fs::create_dir_all(&destination)?;
        std::fs::copy(library, destination.join(&contract.library))?;
        Ok(())
    }
}

pub struct NativeGpuBackend {
    program: String,
    language: String,
    host: String,
    /// Each lazy page's program (EXEC-LOAD-2) and its file beside `program.orb`.
    lazy: Vec<(String, String)>,
    /// The remote files the app carries (`bundle-files.json`), which `orb` downloads beside it.
    bundled: String,
    /// The compiled themes sheet and the font files it names, which the native host paints instead of building them.
    themes: orbital_core_base::theme::ThemeSheet,
    /// The app's Firebase config (`google-services.json`), which turns the template's sign-in on.
    firebase_config: Option<String>,
}

impl NativeGpuBackend {
    pub fn new(
        schema: &OrbitalSchema,
        language: String,
        backend_url: Option<&str>,
        lazy: &[orbital_core_base::shell_protocol::LazyProgram],
        themes: orbital_core_base::theme::ThemeSheet,
    ) -> Result<Self, serde_json::Error> {
        let canonical = |schema: &OrbitalSchema| -> Result<String, serde_json::Error> {
            orbital_core_base::json_value::program_document(schema).map_err(<serde_json::Error as serde::ser::Error>::custom)
        };
        let program = canonical(schema)?;
        let lazy = lazy
            .iter()
            .map(|page| Ok((page.orb_ref.clone(), canonical(&page.program)?)))
            .collect::<Result<Vec<_>, serde_json::Error>>()?;
        let host = match backend_url {
            Some(url) => serde_json::json!({ "mode": "server", "backendUrl": url }),
            None => serde_json::json!({ "mode": "embedded" }),
        };
        let bundled = orbital_core_base::native_bundle::BundledFiles::from_theme_files(&themes.files);
        Ok(Self {
            program,
            language,
            host: serde_json::to_string(&host)?,
            lazy,
            bundled: serde_json::to_string(&bundled)?,
            themes,
            firebase_config: None,
        })
    }

    /// Ship `config` as the app's `google-services.json`.
    pub fn with_firebase_config(mut self, config: String) -> Self {
        self.firebase_config = Some(config);
        self
    }
}

impl Backend for NativeGpuBackend {
    fn name(&self) -> &'static str {
        "android-native-gpu"
    }

    fn generate(&self, _module: &OirModule) -> GeneratedOutput {
        let mut files = vec![
            GeneratedFile::new("app/src/main/assets/program.orb", self.program.clone()),
            GeneratedFile::new("app/src/main/assets/language.json", self.language.clone()),
            GeneratedFile::new("app/src/main/assets/native-host.json", self.host.clone()),
            GeneratedFile::new(
                format!("app/src/main/assets/{}", orbital_core_base::native_bundle::BUNDLED_FILES),
                self.bundled.clone(),
            ),
        ];
        files.push(GeneratedFile::new(format!("app/src/main/assets/{}", orbital_core_base::theme::THEME_SHEET_CSS_FILE), self.themes.css.clone()));
        files.push(GeneratedFile::new(format!("app/src/main/assets/{}", orbital_core_base::theme::THEME_SHEET_FILES_FILE), self.themes.files_json()));
        files.extend(
            self.lazy
                .iter()
                .map(|(orb_ref, program)| GeneratedFile::new(format!("app/src/main/assets/{orb_ref}"), program.clone())),
        );
        if let Some(config) = &self.firebase_config {
            files.push(GeneratedFile::new("app/google-services.json", config.clone()));
        }
        GeneratedOutput {
            files,
            warnings: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(files: &[&str]) -> orbital_core_base::theme::ThemeSheet {
        orbital_core_base::theme::ThemeSheet {
            css: "/* themes */".to_string(),
            files: files.iter().map(|f| f.to_string()).collect(),
            blocks: Vec::new(),
            themes: Vec::new(),
            definitions: Vec::new(),
        }
    }

    #[test]
    fn verify_bundle_accepts_the_shape_the_packager_writes_and_refuses_the_old_one() {
        let contract = native_gpu_contract();
        let root = std::env::temp_dir().join(format!("orbital-verify-bundle-{}", std::process::id()));
        let lib_dir = root.join(&contract.abi);
        std::fs::create_dir_all(&lib_dir).unwrap();
        let mut library = vec![0u8; 64];
        library[..6].copy_from_slice(b"\x7fELF\x02\x01");
        library[18..20].copy_from_slice(&183u16.to_le_bytes());
        std::fs::write(lib_dir.join(&contract.library), &library).unwrap();
        let sha = orbital_core_base::native_bundle::file_sha256(&lib_dir.join(&contract.library)).unwrap();
        let written = serde_json::json!({
            "contractVersion": contract.contract_version,
            "shellVersion": env!("CARGO_PKG_VERSION"),
            "featureSet": contract.production_feature_set,
            "libraries": { contract.abi.clone(): sha.clone() },
        });
        std::fs::write(root.join("manifest.json"), written.to_string()).unwrap();
        assert!(verify_bundle(&root).is_ok());
        let old = serde_json::json!({
            "contractVersion": contract.contract_version,
            "abi": contract.abi,
            "shellVersion": env!("CARGO_PKG_VERSION"),
            "featureSet": contract.production_feature_set,
            "sha256": sha,
        });
        std::fs::write(root.join("manifest.json"), old.to_string()).unwrap();
        assert!(verify_bundle(&root).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_library_is_read_from_the_meta_package_beside_the_platform_package() {
        let contract = native_gpu_contract();
        let root = std::env::temp_dir().join(format!("orbital-native-gpu-meta-{}", std::process::id()));
        let scope = root.join("node_modules/@almadar");
        let executable = scope.join("orb-shell-android-darwin-arm64/bin/orb-shell-android");
        let lib_dir = scope.join("orb-shell-android/native-gpu/android").join(&contract.abi);
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&lib_dir).unwrap();
        let mut library = vec![0u8; 64];
        library[..6].copy_from_slice(b"\x7fELF\x02\x01");
        library[18..20].copy_from_slice(&183u16.to_le_bytes());
        std::fs::write(lib_dir.join(&contract.library), &library).unwrap();
        let manifest = serde_json::json!({
            "contractVersion": contract.contract_version,
            "shellVersion": env!("CARGO_PKG_VERSION"),
            "featureSet": contract.production_feature_set,
            "libraries": serde_json::Map::from_iter([(
                contract.abi.clone(),
                serde_json::json!(orbital_core_base::native_bundle::file_sha256(&lib_dir.join(&contract.library)).unwrap()),
            )]),
        });
        std::fs::write(scope.join("orb-shell-android/native-gpu/android/manifest.json"), manifest.to_string()).unwrap();
        let shell = NativeGpuShell::from_executable(&executable, false).unwrap();
        assert_eq!(shell.bundle, scope.join("orb-shell-android/native-gpu/android"));
        assert_eq!(shell.template, scope.join("orb-shell-android-darwin-arm64/templates/android-native-gpu"));
        assert_eq!(shell.verified_library().unwrap(), lib_dir.join(&contract.library));
        std::fs::remove_dir_all(scope.join("orb-shell-android")).unwrap();
        assert!(shell.verified_library().is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_gpu_template_bundles_the_shared_library_and_names_the_app() {
        let contract = native_gpu_contract();
        let root = std::env::temp_dir().join(format!("orbital-native-gpu-{}", std::process::id()));
        let package = root.join("package");
        let lib_dir = package.join("native-gpu/android").join(&contract.abi);
        std::fs::create_dir_all(&lib_dir).unwrap();
        let mut library = vec![0u8; 64];
        library[..6].copy_from_slice(b"\x7fELF\x02\x01");
        library[18..20].copy_from_slice(&183u16.to_le_bytes());
        std::fs::write(lib_dir.join(&contract.library), &library).unwrap();
        let manifest = serde_json::json!({
            "contractVersion": contract.contract_version,
            "shellVersion": env!("CARGO_PKG_VERSION"),
            "featureSet": contract.production_feature_set,
            "libraries": serde_json::Map::from_iter([(
                contract.abi.clone(),
                serde_json::json!(orbital_core_base::native_bundle::file_sha256(&lib_dir.join(&contract.library)).unwrap()),
            )]),
        });
        std::fs::write(
            package.join("native-gpu/android/manifest.json"),
            manifest.to_string(),
        )
        .unwrap();
        crate::shell::copy_dir_recursive(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("renderers/native/template"),
            &package.join("templates/android-native-gpu"),
        )
        .unwrap();
        let app = root.join("todo-app");
        let shell = NativeGpuShell::from_package_root(&package);
        shell.init_project(&app, "todo-app").unwrap();
        let activity = std::fs::read_to_string(
            app.join("app/src/main/java/io/almadar/nativegpu/MainActivity.java"),
        )
        .unwrap();
        let gradle = std::fs::read_to_string(app.join("app/build.gradle.kts")).unwrap();
        let android_manifest =
            std::fs::read_to_string(app.join("app/src/main/AndroidManifest.xml")).unwrap();
        let library_name = contract
            .library
            .strip_prefix("lib")
            .and_then(|name| name.strip_suffix(".so"))
            .unwrap();
        assert!(activity.contains("package io.almadar.todo_app;"));
        assert!(activity.contains(&format!("System.loadLibrary(\"{library_name}\")")));
        assert!(android_manifest.contains(&format!("android:value=\"{library_name}\"")));
        assert!(gradle.contains("applicationId = \"io.almadar.todo_app\""));
        assert!(gradle.contains(&format!("minSdk = {}", contract.min_api)));
        assert!(app.join("gradlew").is_file());
        assert!(app.join("gradle/wrapper/gradle-wrapper.jar").is_file());
        assert_eq!(
            std::fs::read(app.join("app/src/main/jniLibs/arm64-v8a/liborbital_android_native_gpu.so"))
                .unwrap(),
            library
        );
        let mut research = manifest.clone();
        research["featureSet"] = serde_json::json!(contract.research_feature_set);
        std::fs::write(
            package.join("native-gpu/android/manifest.json"),
            research.to_string(),
        )
        .unwrap();
        assert!(shell.verified_library().is_err());
        let mut research_shell = NativeGpuShell::from_package_root(&package);
        research_shell.research = true;
        assert!(research_shell.verified_library().is_ok());

        let mut bad = manifest;
        bad["featureSet"] = serde_json::json!("native");
        std::fs::write(
            package.join("native-gpu/android/manifest.json"),
            bad.to_string(),
        )
        .unwrap();
        assert!(shell.verified_library().is_err());
        let backend = NativeGpuBackend {
            program: "{}".into(),
            language: "{}".into(),
            host: r#"{"mode":"embedded"}"#.into(),
            lazy: Vec::new(),
            bundled: r#"{"files":[]}"#.into(),
            themes: sheet(&[]),
            firebase_config: None,
        };
        let assets = backend.generate(&OirModule::new("test", "1.0.0")).files;
        assert_eq!(
            assets
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            [
                "app/src/main/assets/program.orb",
                "app/src/main/assets/language.json",
                "app/src/main/assets/native-host.json",
                "app/src/main/assets/bundle-files.json",
                "app/src/main/assets/themes.css",
                "app/src/main/assets/themes.files.json"
            ]
        );
        assert_eq!(assets[2].content, r#"{"mode":"embedded"}"#);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_program_with_lazy_pages_ships_each_lazy_program_beside_program_orb() {
        let blog: OrbitalSchema = orbital_core_base::json_value::from_json_str::<OrbitalSchema>(
            r#"{"name":"App","typeContractVersion":1,"orbitals":[{"name":"Blog","entity":{"name":"Post","fields":[{"name":"id","type":"string"}]},"traits":[],"pages":[{"name":"BlogPage","path":"/blog","traits":[]}]}]}"#,
        )
        .unwrap();
        let home: OrbitalSchema = orbital_core_base::json_value::from_json_str::<OrbitalSchema>(
            r#"{"name":"App","typeContractVersion":1,"orbitals":[{"name":"Home","entity":{"name":"Row","fields":[{"name":"id","type":"string"}]},"traits":[],"pages":[{"name":"HomePage","path":"/","traits":[]}]}]}"#,
        )
        .unwrap();
        let lazy = vec![orbital_core_base::shell_protocol::LazyProgram { orb_ref: "lazy/BlogEN.orb".into(), program: blog }];
        let paths = |lazy: &[orbital_core_base::shell_protocol::LazyProgram]| -> Vec<String> {
            NativeGpuBackend::new(&home, "{}".into(), None, lazy, sheet(&[]))
                .unwrap()
                .generate(&OirModule::new("test", "1.0.0"))
                .files
                .into_iter()
                .map(|file| file.path)
                .collect()
        };
        let with_lazy = paths(&lazy);
        assert!(with_lazy.contains(&"app/src/main/assets/lazy/BlogEN.orb".to_string()), "{with_lazy:?}");
        assert_eq!(paths(&[]).len(), 6, "control: a program with no lazy pages ships its four assets and its theme sheet");
    }

    /// The app's Firebase config rides into the project as `app/google-services.json`, which turns the template's
    /// sign-in on; an app with none ships no such file and its build applies no google-services plugin.
    #[test]
    fn a_firebase_config_ships_as_the_apps_google_services_json() {
        let home: OrbitalSchema = orbital_core_base::json_value::from_json_str::<OrbitalSchema>(
            r#"{"name":"App","typeContractVersion":1,"orbitals":[{"name":"Home","entity":{"name":"Row","fields":[{"name":"id","type":"string"}]},"traits":[],"pages":[{"name":"HomePage","path":"/","traits":[]}]}]}"#,
        )
        .unwrap();
        let config = r#"{"project_info":{"project_id":"p"},"client":[]}"#;
        let files = NativeGpuBackend::new(&home, "{}".into(), None, &[], sheet(&[]))
            .unwrap()
            .with_firebase_config(config.to_string())
            .generate(&OirModule::new("test", "1.0.0"))
            .files;
        let written = files.iter().find(|file| file.path == "app/google-services.json").map(|file| file.content.clone());
        assert_eq!(written.as_deref(), Some(config));
        let plain = NativeGpuBackend::new(&home, "{}".into(), None, &[], sheet(&[])).unwrap().generate(&OirModule::new("test", "1.0.0")).files;
        assert!(plain.iter().all(|file| file.path != "app/google-services.json"), "control: no config, no file");
    }

    /// The theme's font files are listed in `bundle-files.json` for `orb` to download into the app; a theme naming
    /// none lists none.
    #[test]
    fn a_programs_theme_font_files_are_listed_for_the_app_to_carry() {
        let program = |type_scale: &str| -> OrbitalSchema {
            orbital_core_base::json_value::from_json_str::<OrbitalSchema>(&format!(
                r#"{{"name":"App","typeContractVersion":1,"theme":{{"name":"t","tokens":{{"typeScale":{type_scale}}}}},"orbitals":[{{"name":"Home","entity":{{"name":"Row","fields":[{{"name":"id","type":"string"}}]}},"traits":[],"pages":[{{"name":"HomePage","path":"/","traits":[]}}]}}]}}"#
            ))
            .unwrap()
        };
        let listed = |schema: &OrbitalSchema, fonts: &[&str]| -> orbital_core_base::native_bundle::BundledFiles {
            let files = NativeGpuBackend::new(schema, "{}".into(), None, &[], sheet(fonts)).unwrap().generate(&OirModule::new("test", "1.0.0")).files;
            let file = files.iter().find(|file| file.path == "app/src/main/assets/bundle-files.json").expect("bundle-files.json");
            orbital_core_base::json_value::from_json_str(&file.content).unwrap()
        };
        let themed = listed(&program(r#"{"bodyFile":"https://fonts.test/Body.ttf"}"#), &["https://fonts.test/Body.ttf"]);
        assert_eq!(themed.files.iter().map(|f| (f.url.as_str(), f.path.as_str())).collect::<Vec<_>>(), [("https://fonts.test/Body.ttf", "fonts/0")]);
        assert!(listed(&program("{}"), &[]).files.is_empty(), "control: no font file, nothing to carry");
        let files = NativeGpuBackend::new(&program("{}"), "{}".into(), None, &[], sheet(&[])).unwrap().generate(&OirModule::new("test", "1.0.0")).files;
        let written = |name: &str| files.iter().find(|file| file.path == name).map(|file| file.content.as_str());
        assert_eq!(written("app/src/main/assets/themes.css"), Some("/* themes */"), "the compiled sheet ships with the app");
        assert_eq!(written("app/src/main/assets/themes.files.json"), Some("[]"));
    }
}
