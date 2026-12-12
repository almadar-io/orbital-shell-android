//! Android backend code generation.

use orbital_core_base::generate::{Backend, GeneratedFile, GeneratedOutput};
use orbital_core_base::ir::{
    classify_type, render_default_in, render_type, HoistedTypeNames, OirEntity, OirField, OirModule,
    OirType, TargetLiteralRenderer, TargetTypeRenderer, TypeMappingClass,
};
use orbital_core_base::schema::{OrbitalSchema, ServiceDefinition};
use orbital_core_base::str_utils::{
    escape_double_quoted, literal_member_identifier, sanitize_identifier, split_to_camel_case,
    split_to_pascal_case, to_title_case,
};

/// Android code generation backend.
#[derive(Debug, Default, Clone)]
pub struct AndroidBackend {
    /// The schema's resolved form (every `uses` import inlined, every
    /// `TraitReference` flattened to `Inline`) — when set, `generate` bundles
    /// it as `assets/resolved_schema.json` so the in-app kernel (Program B,
    /// §159) mounts without a device-side compiler. `None` for callers with
    /// no resolved schema (existing tests/CLI paths), which emit no extra file.
    resolved_schema: Option<OrbitalSchema>,
    /// The installed language bundle (`language_data::language_bundle_json`), bundled as `assets/language.json`: a
    /// device has no `node_modules` to find the operator table in, so the kernel installs this before it mounts.
    language: Option<String>,
}

impl AndroidBackend {
    /// Create a new Android backend.
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach the schema's resolved form so `generate` also emits
    /// `assets/resolved_schema.json` into the app module.
    pub fn with_resolved_schema(mut self, schema: OrbitalSchema) -> Self {
        self.resolved_schema = Some(schema);
        self
    }

    /// Attach the language bundle so `generate` also emits `assets/language.json`.
    pub fn with_language(mut self, language: String) -> Self {
        self.language = Some(language);
        self
    }
}

impl Backend for AndroidBackend {
    fn generate(&self, module: &OirModule) -> GeneratedOutput {
        let mut files = vec![];
        let mut warnings = vec![];

        let names = hoisted_type_names(module);
        files.push(generate_entities_file(
            &module.distinct_entities(),
            &module.named_types,
            &names,
        ));
        files.push(generate_events_file(module, &names));
        files.push(generate_services_file(&module.services));
        files.push(generate_api_client_file(module));
        files.push(generate_slot_role_file());
        files.push(generate_effect_handlers_file());
        files.push(generate_view_model_file(module));
        files.push(generate_await_renders_file(module));
        files.push(generate_pattern_renderer_type_file());
        files.push(generate_fallback_renderer_file());
        files.extend(
            crate::pack::pack()
                .sources
                .iter()
                .filter(|(rel, _)| !rel.starts_with(PACK_TESTS_PREFIX))
                .map(|(rel, content)| GeneratedFile {
                    path: format!("patterns/core/{rel}"),
                    content: content.clone(),
                }),
        );
        files.extend(generate_bridge_test_files());
        files.push(generate_pattern_snapshot_test_file());
        files.push(generate_app_file(module));
        files.push(generate_generated_activity_file(module));
        if let Some(schema) = &self.resolved_schema {
            files.push(generate_resolved_schema_file(schema));
        }
        if let Some(language) = &self.language {
            files.push(GeneratedFile {
                path: "app/src/main/assets/language.json".to_string(),
                content: language.clone(),
            });
        }

        if module.entities.is_empty() {
            warnings.push("No entities declared in schema.".to_string());
        }
        if module.services.is_empty() {
            warnings.push("No services declared in schema.".to_string());
        }
        if module.traits.is_empty() {
            warnings.push("No traits declared in schema.".to_string());
        }
        if module.pages.is_empty() {
            warnings.push("No pages declared in schema.".to_string());
        }

        GeneratedOutput { files, warnings }
    }

    fn name(&self) -> &'static str {
        "android"
    }
}

/// The names `Entities.kt` and `Events.kt` (one Kotlin package) hoist under, starting from the type names the program
/// declares: its named types and its entity classes.
fn hoisted_type_names(module: &OirModule) -> HoistedTypeNames {
    HoistedTypeNames::new(
        module
            .named_types
            .keys()
            .map(|name| orbital_core_base::type_compat::type_identifier(name))
            .chain(module.distinct_entities().iter().map(|e| kotlin_entity_type(&e.name))),
    )
}

fn generate_entities_file(
    entities: &[OirEntity],
    named_types: &std::collections::BTreeMap<String, OirType>,
    names: &HoistedTypeNames,
) -> GeneratedFile {
    let mut content = String::from(
        "package generated\n\nimport kotlinx.serialization.Serializable\nimport kotlinx.serialization.SerialName\n\n",
    );

    // Named-type declarations (resolver-registered recursive aliases +
    // Phase-3D nominalized anonymous shapes) hoist at file top, before every
    // entity class that references them by bare name — mirroring the TS
    // shell's `emit_named_type_declarations`.
    let file_hoisted = std::cell::RefCell::new(Vec::new());
    for (name, ty) in named_types {
        let ident = orbital_core_base::type_compat::type_identifier(name);
        let rendered = oir_type_to_kotlin_with(ty, &ident, &file_hoisted, names);
        if rendered != ident {
            file_hoisted
                .borrow_mut()
                .push(format!("typealias {ident} = {rendered}"));
        }
    }
    for decl in file_hoisted.into_inner() {
        content.push_str(&decl);
        content.push_str("\n\n");
    }

    for entity in entities {
        content.push_str(&generate_entity_in(entity, names, named_types));
    }

    GeneratedFile {
        path: "Entities.kt".to_string(),
        content,
    }
}

/// Type names the generated Kotlin (stdlib, Compose and the shell's own runtime) uses: an entity
/// class of the same name would shadow it (`class Result` breaks `runCatching { }.getOrNull()`).
const KOTLIN_RESERVED_TYPES: &[&str] = &[
    "Any",
    "Array",
    "Boolean",
    "Box",
    "Button",
    "Card",
    "Char",
    "Color",
    "Column",
    "Double",
    "Enum",
    "Exception",
    "Float",
    "Image",
    "Int",
    "List",
    "Long",
    "Map",
    "Modifier",
    "Nothing",
    "Number",
    "Pair",
    "Result",
    "Row",
    "Set",
    "Short",
    "State",
    "String",
    "Surface",
    "Text",
    "Throwable",
    "Triple",
    "Unit",
];

/// The Kotlin class an entity is declared as: its PascalCase name, or `<Name>Entity` when that
/// name is a type the generated code uses. Only `Entities.kt` names entity types; the wire JSON
/// (field names) is unchanged.
fn kotlin_entity_type(entity: &str) -> String {
    let name = split_to_pascal_case(entity);
    if KOTLIN_RESERVED_TYPES.contains(&name.as_str()) {
        format!("{name}Entity")
    } else {
        name
    }
}

fn kotlin_enum_member(member: &str) -> String {
    literal_member_identifier(member, split_to_pascal_case)
}

fn kotlin_enum_decl(enum_name: &str, values: &[String]) -> String {
    let variants: Vec<String> = values
        .iter()
        .map(|v| {
            format!(
                "\n    @SerialName(\"{}\")\n    {}",
                escape_double_quoted(v),
                kotlin_enum_member(v)
            )
        })
        .collect();
    format!(
        "@Serializable\nenum class {enum_name} {{{}\n}}\n\n",
        variants.join(",")
    )
}

#[cfg(test)]
fn generate_entity(entity: &OirEntity) -> String {
    generate_entity_in(entity, &HoistedTypeNames::default(), &Default::default())
}

fn generate_entity_in(
    entity: &OirEntity,
    names: &HoistedTypeNames,
    named: &std::collections::BTreeMap<String, OirType>,
) -> String {
    let mut out = String::new();
    let class_name = kotlin_entity_type(&entity.name);

    // Emit nested enums for enum-valued fields first.
    for field in &entity.fields {
        if let Some(values) = &field.enum_values {
            if !values.is_empty() {
                let enum_name = names.child(&class_name, &field.name);
                out.push_str(&kotlin_enum_decl(&enum_name, values));
            }
        }
    }

    let hoisted = std::cell::RefCell::new(Vec::new());
    let mut fields_out = String::new();

    for field in entity.fields.iter().filter(|f| f.name != "id") {
        let field_name = kotlin_identifier(&split_to_camel_case(&field.name));
        let (type_hint, optional) = type_for_field(entity, field, names);
        let context = names.child(&class_name, &field.name);
        let kotlin_type = oir_type_to_kotlin_with(&type_hint, &context, &hoisted, names);
        let default = field.default.as_ref().and_then(|v| {
            match render_default_in(
                &KotlinLiteral {
                    union_name: &context,
                },
                v,
                &type_hint,
                None,
                named,
            ) {
                Ok(rendered) => rendered,
                Err(mismatch) => Some(mismatch.marker()),
            }
        });
        let opt = if optional { "?" } else { "" };

        let decl = if let Some(d) = default {
            format!(
                "    @SerialName(\"{}\")\n    val {}: {}{} = {}",
                field.name, field_name, kotlin_type, opt, d
            )
        } else if optional {
            format!(
                "    @SerialName(\"{}\")\n    val {}: {}? = null",
                field.name, field_name, kotlin_type
            )
        } else {
            format!(
                "    @SerialName(\"{}\")\n    val {}: {}",
                field.name, field_name, kotlin_type
            )
        };
        fields_out.push_str(&decl);
        fields_out.push_str(",\n");
    }

    // Hoisted struct/union declarations render before the entity class, the
    // same position as the field enums above.
    for decl in hoisted.into_inner() {
        out.push_str(&decl);
        out.push_str("\n\n");
    }

    out.push_str(&format!(
        "/**\n * {} entity.\n */\n",
        entity.description.as_deref().unwrap_or(&entity.name)
    ));
    out.push_str("@Serializable\n");
    out.push_str(&format!("data class {}(\n", class_name));
    out.push_str("    val id: String? = null,\n");
    out.push_str(&fields_out);

    out.push_str(")\n\n");
    out
}

/// A payload field's entity reference to an entity this module does not declare reads as raw JSON, as in the
/// TypeScript shell (an imported atom's entity has no class here).
fn payload_type_local(ty: &OirType, local: &std::collections::BTreeSet<&str>) -> OirType {
    match ty {
        OirType::Row { entity } if !local.contains(entity.as_str()) => OirType::Node,
        OirType::Array { inner } => OirType::Array {
            inner: Box::new(payload_type_local(inner, local)),
        },
        OirType::Optional { inner } => OirType::Optional {
            inner: Box::new(payload_type_local(inner, local)),
        },
        OirType::Map { key, value } => OirType::Map {
            key: key.clone(),
            value: Box::new(payload_type_local(value, local)),
        },
        other => other.clone(),
    }
}

/// The payload classes of every event a trait declares or emits with a payload, named `<Trait><EVENT>Payload`
/// as in the TypeScript shell, fields sorted by name.
fn generate_events_file(module: &OirModule, names: &HoistedTypeNames) -> GeneratedFile {
    let mut content = String::from(
        "package generated\n\nimport kotlinx.serialization.Serializable\nimport kotlinx.serialization.SerialName\n\n",
    );
    let local: std::collections::BTreeSet<&str> =
        module.entities.iter().map(|e| e.name.as_str()).collect();
    let mut payloads: std::collections::BTreeMap<String, Vec<(String, OirType, bool)>> =
        std::collections::BTreeMap::new();
    for t in &module.traits {
        for event in &t.events {
            let fields: Vec<(String, OirType, bool)> = event
                .payload_fields()
                .into_iter()
                .map(|f| {
                    (
                        f.name,
                        payload_type_local(&f.field_type, &local),
                        f.required,
                    )
                })
                .collect();
            if fields.is_empty() {
                continue;
            }
            payloads.insert(
                format!(
                    "{}{}Payload",
                    sanitize_identifier(&t.name, &[]),
                    sanitize_identifier(&event.key, &[])
                ),
                fields,
            );
        }
    }
    for (class_name, fields) in payloads {
        let hoisted = std::cell::RefCell::new(Vec::new());
        let mut fields_out = String::new();
        for (name, ty, required) in &fields {
            let (inner, optional) = ty.effective(*required);
            let kotlin_type =
                oir_type_to_kotlin_with(inner, &names.child(&class_name, name), &hoisted, names);
            fields_out.push_str(&format!(
                "    @SerialName(\"{}\")\n    val {}: {}{},\n",
                escape_double_quoted(name),
                kotlin_identifier(&split_to_camel_case(name)),
                kotlin_type,
                if optional { "? = null" } else { "" }
            ));
        }
        for decl in hoisted.into_inner() {
            content.push_str(&decl);
            content.push_str("\n\n");
        }
        content.push_str(&if fields_out.is_empty() {
            format!("@Serializable\nclass {class_name}\n\n")
        } else {
            format!("@Serializable\ndata class {class_name}(\n{fields_out})\n\n")
        });
    }
    for t in &module.traits {
        let knobs = t.config_fields();
        if knobs.is_empty() {
            continue;
        }
        let class_name = format!("{}Config", sanitize_identifier(&t.name, &[]));
        let hoisted = std::cell::RefCell::new(Vec::new());
        let mut fields_out = String::new();
        for knob in &knobs {
            let name = &knob.name;
            let context = names.child(&class_name, name);
            let ty = match knob.enum_values.as_ref().filter(|v| !v.is_empty()) {
                Some(values) => {
                    hoisted
                        .borrow_mut()
                        .push(kotlin_enum_decl(&context, values).trim_end().to_string());
                    OirType::Enum {
                        name: context.clone(),
                    }
                }
                None => knob.field_type.clone(),
            };
            let (inner, optional) = ty.effective(true);
            let kotlin_type = oir_type_to_kotlin_with(inner, &context, &hoisted, names);
            let default = knob.default.as_ref().and_then(|v| {
                match render_default_in(
                    &KotlinLiteral {
                        union_name: &context,
                    },
                    v,
                    inner,
                    None,
                    &module.named_types,
                ) {
                    Ok(rendered) => rendered,
                    Err(mismatch) => Some(mismatch.marker()),
                }
            });
            let tail = match default {
                Some(d) => format!("{}{} = {}", kotlin_type, if optional { "?" } else { "" }, d),
                None => format!("{kotlin_type}? = null"),
            };
            fields_out.push_str(&format!(
                "    @SerialName(\"{}\")\n    val {}: {},\n",
                escape_double_quoted(name),
                kotlin_identifier(&split_to_camel_case(name)),
                tail
            ));
        }
        for decl in hoisted.into_inner() {
            content.push_str(&decl);
            content.push_str("\n\n");
        }
        content.push_str(&if fields_out.is_empty() {
            format!("@Serializable\nclass {class_name}\n\n")
        } else {
            format!("@Serializable\ndata class {class_name}(\n{fields_out})\n\n")
        });
    }
    GeneratedFile {
        path: "Events.kt".to_string(),
        content,
    }
}

fn oir_type_to_kotlin_with(
    type_: &OirType,
    context_name: &str,
    hoisted: &std::cell::RefCell<Vec<String>>,
    names: &HoistedTypeNames,
) -> String {
    render_type(
        &KotlinRenderer {
            context_name: context_name.to_string(),
            hoisted,
            names,
        },
        type_,
        None,
    )
}

/// The type to render at `field`'s position plus whether that position is
/// optional, routed through `OirField::effective_type` so an
/// `Optional`-wrapped `field_type` and a `required: false` flag are read
/// once — never combined into a double `?` downstream. An enum-valued field
/// (`field.enum_values` set) still overrides the rendered type to
/// `<Entity><Field>` regardless of its declared `OirType`, but the
/// optionality comes from `effective_type` the same as every other field.
fn type_for_field(entity: &OirEntity, field: &OirField, names: &HoistedTypeNames) -> (OirType, bool) {
    let (ty, optional) = field.effective_type();
    if field.enum_values.is_some() {
        let enum_name = names.child(&kotlin_entity_type(&entity.name), &field.name);
        return (OirType::Enum { name: enum_name }, optional);
    }
    (ty.clone(), optional)
}

fn generate_services_file(services: &[orbital_core_base::schema::ServiceRef]) -> GeneratedFile {
    let mut content = String::from(
        "package generated\n\nimport kotlinx.serialization.Serializable\nimport kotlinx.serialization.SerialName\n\n",
    );
    content.push_str("/**\n * Service configuration generated from the schema.\n */\n\n");

    for service_ref in services {
        let Some(def) = service_ref.as_inline() else {
            continue;
        };

        match def {
            ServiceDefinition::Rest(rest) => {
                let class_name = format!("{}RestConfig", split_to_pascal_case(&rest.name));
                content.push_str("@Serializable\n");
                content.push_str(&format!("data class {}(\n", class_name));
                content.push_str(&format!(
                    "    @SerialName(\"baseUrl\")\n    val baseUrl: String = \"{}\",\n",
                    escape_double_quoted(&rest.base_url)
                ));
                if let Some(headers) = &rest.headers {
                    let header_entries: Vec<String> = headers
                        .iter()
                        .map(|(k, v)| {
                            format!(
                                "        \"{}\" to \"{}\"",
                                escape_double_quoted(k),
                                escape_double_quoted(v)
                            )
                        })
                        .collect();
                    content.push_str("    @SerialName(\"headers\")\n");
                    content.push_str(&format!(
                        "    val headers: Map<String, String> = mapOf(\n{}\n    ),\n",
                        header_entries.join(",\n")
                    ));
                }
                content.push_str(")\n\n");
            }
            ServiceDefinition::Socket(socket) => {
                let class_name = format!("{}SocketConfig", split_to_pascal_case(&socket.name));
                content.push_str("@Serializable\n");
                content.push_str(&format!("data class {}(\n", class_name));
                content.push_str(&format!(
                    "    @SerialName(\"url\")\n    val url: String = \"{}\"\n) \n\n",
                    escape_double_quoted(&socket.url)
                ));
            }
            ServiceDefinition::Mcp(mcp) => {
                let class_name = format!("{}McpConfig", split_to_pascal_case(&mcp.name));
                content.push_str("@Serializable\n");
                content.push_str(&format!("data class {}(\n", class_name));
                content.push_str(&format!(
                    "    @SerialName(\"serverPath\")\n    val serverPath: String = \"{}\"\n) \n\n",
                    escape_double_quoted(&mcp.server_path)
                ));
            }
        }
    }

    GeneratedFile {
        path: "Services.kt".to_string(),
        content,
    }
}

/// `OrbitalApi` narrows to the two calls a kernel-backed client needs: post
/// one server leg (the "server leg" a local `kernel.dispatch` produced) to
/// the canonical route, and subscribe to the live-push channel. The caller
/// (the generated view model) supplies `orbital` — the codegen-baked
/// first-declared-orbital name (`AndroidBackend::generate`), the SAME name
/// `orbital_kernel_init` resolves on-device, so the route always addresses
/// the orbital the local kernel actually registered.
fn generate_api_client_file(_module: &OirModule) -> GeneratedFile {
    let content = format!(include_str!("../hosts/APIClient.kt.tpl"),);

    GeneratedFile {
        path: "ApiClient.kt".to_string(),
        content,
    }
}

fn generate_slot_role_file() -> GeneratedFile {
    let content = r#"package generated

/** Layout role for a named UI slot — mirrors orbital_core::SlotRole. */
enum class SlotRole {
    Main, Sidebar, Drawer, Modal, Overlay, Toast, HudTop, HudBottom, Floating, System
}

/** Classify a slot name into its layout role. Mirrors orbital_core::slot_role. */
fun slotRole(name: String): SlotRole = when {
    name == "main" || name == "content" || name == "screen" -> SlotRole.Main
    name == "sidebar" -> SlotRole.Sidebar
    name == "drawer" || name == "dock" -> SlotRole.Drawer
    name == "modal" || name == "center" -> SlotRole.Modal
    name == "overlay" -> SlotRole.Overlay
    name == "toast" -> SlotRole.Toast
    name == "hud-bottom" -> SlotRole.HudBottom
    name == "hud" || name == "hud-top" -> SlotRole.HudTop
    name == "floating" -> SlotRole.Floating
    name == "system" -> SlotRole.System
    name.startsWith("overlay.") -> SlotRole.Overlay
    name.startsWith("hud.") -> SlotRole.HudTop
    else -> SlotRole.Main
}
"#
    .to_string();

    GeneratedFile {
        path: "SlotRole.kt".to_string(),
        content,
    }
}

fn generate_effect_handlers_file() -> GeneratedFile {
    let content = include_str!("../runtime/EffectHandlers.kt.tpl").to_string();

    GeneratedFile {
        path: "EffectHandlers.kt".to_string(),
        content,
    }
}

/// Trait name -> declared initial state (`OirTrait::initial_state`, falling
/// back to the first declared state). Seeded client-side because the server
/// is stateless per request and exposes no `GET /state` — mirrors the TS
/// hook's own `initialState` constant (`trait_logic.rs`).
fn kotlin_initial_states_table(module: &OirModule) -> String {
    if module.traits.is_empty() {
        return "emptyMap()".to_string();
    }
    let entries: Vec<String> = module
        .traits
        .iter()
        .map(|t| {
            let initial = t
                .initial_state()
                .map(|s| s.name.clone())
                .or_else(|| t.states.first().map(|s| s.name.clone()))
                .unwrap_or_else(|| "idle".to_string());
            format!(
                "        \"{}\" to \"{}\",",
                escape_double_quoted(&t.name),
                escape_double_quoted(&initial)
            )
        })
        .collect();
    format!("mapOf(\n{}\n    )", entries.join("\n"))
}

/// Traits referenced via `@trait.X` by a sibling's render-ui. They paint only inside the host's
/// frame, so they never own `main` (`orbital_core::ir::build_embedded_trait_set`).
fn kotlin_embedded_traits_set(module: &OirModule) -> String {
    let mut names: Vec<String> = orbital_core_base::ir::build_embedded_trait_set(module)
        .into_iter()
        .collect();
    names.sort();
    if names.is_empty() {
        return "emptySet()".to_string();
    }
    let quoted: Vec<String> = names
        .iter()
        .map(|n| format!("\"{}\"", escape_double_quoted(n)))
        .collect();
    format!("setOf({})", quoted.join(", "))
}

/// Traits that declare an `INIT` event — only these auto-dispatch on mount,
/// mirroring the TS shell's `generate_auto_init_effect` (a trait with no
/// declared `INIT` handler never sends one).
fn declares_init(module: &OirModule, name: &str) -> bool {
    module
        .traits
        .iter()
        .any(|t| t.name == name && t.events.iter().any(|e| e.key == "INIT"))
}

/// Traits INITed at app mount: every trait declaring `INIT` except those only
/// gated pages bind (`orbital_core::ir::gated_only_traits`), which INIT when
/// their page first composes for an authenticated viewer.
fn kotlin_traits_with_init_set(module: &OirModule) -> String {
    let gated = orbital_core_base::ir::gated_only_traits(module);
    let names: Vec<String> = module
        .traits
        .iter()
        .filter(|t| t.events.iter().any(|e| e.key == "INIT"))
        .filter(|t| !gated.contains(&t.name))
        .map(|t| format!("\"{}\"", escape_double_quoted(&t.name)))
        .collect();
    if names.is_empty() {
        "emptySet()".to_string()
    } else {
        format!("setOf({})", names.join(", "))
    }
}

/// `mapOf(path to listOf(trait, ...))` — each gated page's INIT-declaring gated-only traits.
fn kotlin_gated_page_traits(module: &OirModule) -> String {
    let entries: Vec<String> = orbital_core_base::ir::gated_page_traits(module)
        .into_iter()
        .filter_map(|(path, traits)| {
            let names: Vec<String> = traits
                .iter()
                .filter(|t| declares_init(module, t))
                .map(|t| format!("\"{}\"", escape_double_quoted(t)))
                .collect();
            (!names.is_empty()).then(|| {
                format!(
                    "\"{}\" to listOf({})",
                    escape_double_quoted(&path),
                    names.join(", ")
                )
            })
        })
        .collect();
    if entries.is_empty() {
        "emptyMap()".to_string()
    } else {
        format!("mapOf({})", entries.join(", "))
    }
}

/// `AwaitRenders.kt`: the compiler's `await_render` predictions (`OirModule::await_render_rows`)
/// outside the web's portal slots, read while a server leg is in flight.
fn generate_await_renders_file(module: &OirModule) -> GeneratedFile {
    let rows: Vec<_> = module
        .await_render_rows()
        .into_iter()
        .filter(|row| !orbital_core_base::slots::is_portal_slot(&row.slot))
        .collect();
    let rows = serde_json::to_string(&rows)
        .expect("await-render rows serialize")
        .replace('$', "${'$'}");
    let content = include_str!("../runtime/AwaitRenders.kt.tpl").replace("__ROWS__", &rows);
    GeneratedFile {
        path: "AwaitRenders.kt".to_string(),
        content,
    }
}

fn generate_view_model_file(module: &OirModule) -> GeneratedFile {
    let base_url = module
        .services
        .iter()
        .filter_map(|s| s.as_inline())
        .find_map(|def| match def {
            ServiceDefinition::Rest(r) => Some(r.base_url.clone()),
            _ => None,
        })
        .unwrap_or_else(|| "http://10.0.2.2:3030".to_string());
    let initial_states = kotlin_initial_states_table(module);
    let traits_with_init = kotlin_traits_with_init_set(module);
    let gated_page_traits = kotlin_gated_page_traits(module);
    let embedded_traits = kotlin_embedded_traits_set(module);

    let content = format!(
        include_str!("../hosts/OrbitalViewModel.kt.tpl"),
        base_url = base_url,
        initial_states = initial_states,
        traits_with_init = traits_with_init,
        gated_page_traits = gated_page_traits,
        embedded_traits = embedded_traits,
        host_sign_in_route = orbital_core_base::schema::HOST_SIGN_IN_ROUTE
    );

    GeneratedFile {
        path: "OrbitalViewModel.kt".to_string(),
        content,
    }
}

fn generate_pattern_renderer_type_file() -> GeneratedFile {
    let content = r#"package generated.patterns

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import kotlinx.serialization.json.JsonElement

/**
 * Common renderer signature for all Almadar patterns.
 */
typealias PatternRenderer = @Composable (
    props: JsonElement,
    modifier: Modifier,
    onEvent: (String, JsonElement?) -> Unit
) -> Unit
"#
    .to_string();

    GeneratedFile {
        path: "patterns/PatternRenderer.kt".to_string(),
        content,
    }
}

fn generate_fallback_renderer_file() -> GeneratedFile {
    let content = r#"package generated.patterns.core

import android.content.pm.ApplicationInfo
import android.util.Log
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Card
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import kotlinx.serialization.json.JsonElement

/**
 * Fallback renderer for patterns that do not have a native Compose mapping
 * yet. A release build must never show a debug placeholder to a real user,
 * so it renders nothing there; a debug build shows the placeholder card AND
 * logs the unsupported pattern name once (not on every recomposition). There
 * is no `BuildConfig.DEBUG` available here — this file lives in the fixed
 * `generated` package, not the app's `namespace` package `BuildConfig` is
 * generated into, so debuggability is read off the app's own manifest flag
 * instead (`ApplicationInfo.FLAG_DEBUGGABLE`), which works regardless of the
 * app's package name.
 */
private val loggedFallbackPatterns = kotlin.collections.mutableSetOf<String>()

@Composable
fun FallbackRenderer(
    patternName: String,
    props: JsonElement,
    modifier: Modifier = Modifier,
    onEvent: (String, JsonElement?) -> Unit = { _, _ -> }
) {
    val context = LocalContext.current
    val isDebug = (context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0
    if (!isDebug) return
    if (loggedFallbackPatterns.add(patternName)) {
        Log.w("Orbital", "Unsupported pattern: $patternName")
    }
    Card(modifier = modifier.padding(8.dp)) {
        Column(modifier = Modifier.padding(16.dp)) {
            Text("Unsupported pattern: $patternName")
            Text("Props: $props")
        }
    }
}
"#
    .to_string();

    GeneratedFile {
        path: "patterns/core/FallbackRenderer.kt".to_string(),
        content,
    }
}

/// The page boundary for `access: authenticated`, the native twin of `PageAccessHost`
/// (`@almadar/ui/providers`): the circuit composes only for an authenticated viewer, keyed by that
/// viewer; any other viewer sees nothing and is sent to the app's declared `signIn` route.
const AUTHENTICATED_PAGE_KOTLIN: &str = r#"/** Page boundary of an `access: authenticated` page (twin of the web `PageAccessHost`). */
@Composable
private fun AuthenticatedPage(
    path: String,
    signIn: String,
    viewModel: OrbitalViewModel,
    navController: NavHostController,
    content: @Composable () -> Unit
) {
    val session by viewModel.session.collectAsState()
    if (session != null || viewModel.hasLaunchToken) {
        val viewer = session?.uid ?: "launch-token"
        LaunchedEffect(path, viewer) { viewModel.mountGatedPage(path, viewer) }
        key(session?.uid) { content() }
    } else {
        LaunchedEffect(path, signIn) {
            if (signIn.isNotEmpty()) navController.navigate(signIn) { popUpTo(path) { inclusive = true } }
        }
    }
}

"#;

fn generate_app_file(module: &OirModule) -> GeneratedFile {
    let app_name = to_title_case(&module.name);
    let start_route = module
        .initial_page()
        .map(|p| p.path.clone())
        .unwrap_or_else(|| "/".to_string());

    let sign_in = escape_double_quoted(
        module
            .site
            .as_ref()
            .and_then(|site| site.sign_in.as_deref())
            .unwrap_or_default(),
    );
    let page_routes: Vec<String> = module
        .pages
        .iter()
        .map(|p| {
            let path = escape_double_quoted(&p.path);
            let name = escape_double_quoted(&p.name);
            let trait_names = p
                .traits
                .iter()
                .map(|t| format!("\"{}\"", escape_double_quoted(&t.trait_name)))
                .collect::<Vec<_>>()
                .join(", ");
            let page = format!("GeneratedPage(\"{name}\", viewModel, listOf({trait_names}))");
            if p.access == Some(orbital_core_base::schema::PageAccess::Authenticated) {
                format!(
                    "                composable(\"{path}\") {{ AuthenticatedPage(\"{path}\", \"{sign_in}\", viewModel, navController) {{ {page} }} }}"
                )
            } else {
                format!("                composable(\"{path}\") {{ {page} }}")
            }
        })
        .collect();
    let any_gated = module
        .pages
        .iter()
        .any(|p| p.access == Some(orbital_core_base::schema::PageAccess::Authenticated));
    let authenticated_page = if any_gated {
        AUTHENTICATED_PAGE_KOTLIN
    } else {
        ""
    };
    let not_found_navigation = module
        .not_found_page()
        .map(|p| {
            format!(
                "\n                navController.navigate(\"{}\")",
                escape_double_quoted(&p.path)
            )
        })
        .unwrap_or_default();
    let host_route = "                composable(OrbitalViewModel.HOST_SIGN_IN_ROUTE) { OrbitalSignInScreen(viewModel) }\n";
    let pages_block = if page_routes.is_empty() {
        format!("{host_route}                // no pages declared\n")
    } else {
        format!("{host_route}{}\n", page_routes.join("\n"))
    };

    let content = format!(
        r#"package generated

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Snackbar
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.key
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import generated.patterns.core.AlmadarTheme
import generated.patterns.core.AlmadarThemeModeControl
import generated.patterns.core.LocalAlmadarCanvasTheme
import generated.patterns.core.LocalAlmadarResolvedMotion
import generated.patterns.core.LocalAlmadarPageHeight
import generated.patterns.core.AlmadarEnterTiming
import generated.patterns.core.almadarSlotEnter
import generated.patterns.core.almadarSurfaceEnter
import generated.patterns.core.LocalAlmadarThemeMode
import generated.patterns.core.ColorMode
import generated.patterns.core.CorePatternRegistry
import generated.patterns.core.OrbitalSignInScreen
import generated.patterns.core.VerificationIds
import generated.patterns.core.verificationContainer
import generated.patterns.core.verificationWindowRoot
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonPrimitive

/**
 * Root composable generated for {}.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
fun GeneratedApp(viewModel: OrbitalViewModel = viewModel()) {{
    val navController = rememberNavController()
    val snackbarHostState = remember {{ SnackbarHostState() }}

    LaunchedEffect(Unit) {{
        viewModel.initAllTraits()
    }}

    LaunchedEffect(viewModel.isReady) {{
        if (viewModel.isReady) viewModel.openInitialRoute("{1}")
    }}

    // The native tick clock runs one pass per composition frame, only while the app is resumed.
    val lifecycleOwner = LocalLifecycleOwner.current
    LaunchedEffect(viewModel.isReady, viewModel.hasTicks) {{
        if (!viewModel.isReady || !viewModel.hasTicks) return@LaunchedEffect
        lifecycleOwner.lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {{
            viewModel.frameResume()
            try {{
                while (true) {{
                    val nowMs = withFrameNanos {{ it / 1_000_000L }}
                    viewModel.runFrame(nowMs)
                }}
            }} finally {{
                viewModel.framePause()
            }}
        }}
    }}

    LaunchedEffect(Unit) {{
        viewModel.navigationEvents.collect {{ path ->
            try {{
                navController.navigate(path)
            }} catch (e: IllegalArgumentException) {{
                android.util.Log.e("Orbital", "navigate to undeclared route $path", e){not_found_navigation}
            }}
        }}
    }}

    LaunchedEffect(Unit) {{
        viewModel.rootReplacements.collect {{ path ->
            try {{
                navController.navigate(path) {{
                    popUpTo(navController.graph.startDestinationId) {{ inclusive = true }}
                }}
            }} catch (e: IllegalArgumentException) {{
                android.util.Log.e("Orbital", "initial route is undeclared: $path", e)
            }}
        }}
    }}

    LaunchedEffect(Unit) {{
        viewModel.notifications.collect {{ message ->
            snackbarHostState.showSnackbar(message)
        }}
    }}

    // The signed-in ID token is refreshed whenever the app returns to the foreground.
    val resumeOwner = LocalLifecycleOwner.current
    LaunchedEffect(Unit) {{
        resumeOwner.lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {{ viewModel.refreshSession() }}
    }}

    AlmadarTheme(tokens = viewModel.themeTokens, mode = viewModel.themeMode) {{
        CompositionLocalProvider(LocalAlmadarThemeMode provides AlmadarThemeModeControl(viewModel.themeMode == ColorMode.Dark) {{ viewModel.toggleThemeMode() }}, LocalAlmadarCanvasTheme provides viewModel.canvasTheme, LocalAlmadarResolvedMotion provides viewModel.motion) {{
        Scaffold(
            // testTag -> resource-id, so `uiautomator dump` exposes every `action-*`/`pattern-*`/`row-*`/`field-*` tag.
            modifier = Modifier.fillMaxSize().semantics {{ testTagsAsResourceId = true }},
            snackbarHost = {{ SnackbarHost(snackbarHostState) }}
        ) {{ padding ->
            // The kernel loads off the main thread (resolved_schema.json read +
            // register_schema) — show a loading state until its first snapshot
            // lands, never render a page against an unready kernel handle.
            if (!viewModel.isReady) {{
                Box(modifier = Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) {{
                    CircularProgressIndicator()
                }}
            }} else {{
                NavHost(
                    navController = navController,
                    startDestination = "{}",
                    modifier = Modifier.padding(padding)
                ) {{
{}}}
                }}
            }}
        }}
        }}
    }}

{}/**
 * Render a JsonElement slot via the pattern registry. `envelope` is always an
 * `eventEnvelope` (`RenderersCommon.kt`) — `{{"sourceTrait": …, "actionPayload":
 * …}}`, `actionPayload` absent when there is none — so a control under
 * `@trait.InlineButtonRender3` dispatches to that trait, not `traitName`/the
 * raw payload, although every SlotContent in a page shares one `traitName`
 * (mirrors `helpers.rs::queue_event`'s `source_trait`).
 */
@Composable
private fun SlotContent(
    content: JsonElement,
    modifier: Modifier = Modifier,
    traitName: String,
    viewModel: OrbitalViewModel,
    slot: String,
    tagged: Boolean = true
) {{
    val type = (content as? JsonObject)?.get("type")?.jsonPrimitive?.content ?: "unknown"
    Box(modifier = if (tagged) Modifier.verificationContainer(VerificationIds.slot(slot)) else Modifier) {{
        CorePatternRegistry.get(type)(
            content,
            modifier,
            {{ event, envelope ->
                if (event == OrbitalViewModel.NAVIGATE_EVENT) {{
                    viewModel.navigate(envelope)
                }} else {{
                    val obj = envelope as? JsonObject
                    val source = obj?.get("sourceTrait")?.jsonPrimitive?.contentOrNull ?: traitName
                    val payload = obj?.get("actionPayload")
                    viewModel.sendEvent(source, event, payload = payload)
                }}
            }}
        )
    }}
}}

/**
 * Generated screen for a single page.
 *
 * Renders the Main-role slot as the page body; every other populated slot is
 * dispatched by its SlotRole to the appropriate Compose overlay widget.
 * A null slot value (cleared by "render-ui <slot> null") closes that overlay.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun GeneratedPage(pageName: String, viewModel: OrbitalViewModel, traitNames: List<String>) {{
    val uiSlots by viewModel.slotsWithAwaiting.collectAsState()
    val traitContentMap by viewModel.contentWithAwaiting.collectAsState()
    val mainOrder by viewModel.mainOrderWithAwaiting.collectAsState()
    val lastMainWriter by viewModel.lastMainWriter.collectAsState()

    // Bound traits with a live Main-role render, in first-write order. The trait
    // events fall back to is the most recent
    // writer, else the last live trait, else the first declared one.
    val liveTraits = mainOrder.filter {{ it in traitNames }}
    val traitName = lastMainWriter?.takeIf {{ it in liveTraits }} ?: liveTraits.lastOrNull() ?: traitNames.firstOrNull() ?: ""

    LaunchedEffect(Unit) {{
        traitNames.filter {{ it.isNotEmpty() }}.forEach {{ viewModel.initTrait(it) }}
    }}

    // The page body stacks every live writer's Main-role render, each spliced
    // against every peer's current content; every other populated slot is
    // classified by SlotRole and spliced the same way (recomputed whenever
    // `traitContent` changes, so a peer's later render re-splices reactively).
    val mainContents = liveTraits.mapNotNull {{ name ->
        traitContentMap[name]?.let {{ name to spliceContent(it, traitContentMap, name) }}
    }}
    mainContents.forEach {{ (name, _) ->
        key(name) {{
            DisposableEffect(name) {{
                viewModel.setTraitOnScreen(name, true)
                onDispose {{ viewModel.setTraitOnScreen(name, false) }}
            }}
        }}
    }}
    val modalSlot = uiSlots.entries
        .firstOrNull {{ slotRole(it.key) == SlotRole.Modal }}
        ?.let {{ it.key to spliceContent(it.value, traitContentMap, traitName) }}
    val drawerSlot = uiSlots.entries
        .firstOrNull {{ slotRole(it.key) == SlotRole.Drawer }}
        ?.let {{ it.key to spliceContent(it.value, traitContentMap, traitName) }}
    val overlaySlots = uiSlots.entries
        .filter {{ slotRole(it.key) == SlotRole.Overlay }}
        .map {{ it.key to spliceContent(it.value, traitContentMap, traitName) }}
    val toastSlot = uiSlots.entries
        .firstOrNull {{ slotRole(it.key) == SlotRole.Toast }}
        ?.let {{ it.key to spliceContent(it.value, traitContentMap, traitName) }}
    val hudTopSlot = uiSlots.entries
        .firstOrNull {{ slotRole(it.key) == SlotRole.HudTop }}
        ?.let {{ it.key to spliceContent(it.value, traitContentMap, traitName) }}
    val hudBottomSlot = uiSlots.entries
        .firstOrNull {{ slotRole(it.key) == SlotRole.HudBottom }}
        ?.let {{ it.key to spliceContent(it.value, traitContentMap, traitName) }}
    val sidebarSlot = uiSlots.entries
        .firstOrNull {{ slotRole(it.key) == SlotRole.Sidebar }}
        ?.let {{ it.key to spliceContent(it.value, traitContentMap, traitName) }}
    val floatingSlots = uiSlots.entries
        .filter {{ slotRole(it.key) == SlotRole.Floating }}
        .map {{ it.key to spliceContent(it.value, traitContentMap, traitName) }}

    val drawerState = rememberDrawerState(
        initialValue = if (drawerSlot != null) DrawerValue.Open else DrawerValue.Closed
    )
    val scope = rememberCoroutineScope()
    LaunchedEffect(drawerSlot) {{
        if (drawerSlot != null) scope.launch {{ drawerState.open() }}
        else scope.launch {{ drawerState.close() }}
    }}

    ModalNavigationDrawer(
        drawerState = drawerState,
        drawerContent = {{
            drawerSlot?.let {{ (name, content) ->
                SlotContent(content, Modifier.fillMaxHeight().wrapContentSize(), traitName, viewModel, name)
            }}
        }}
    ) {{
        Box(modifier = Modifier.fillMaxSize()) {{
            // Page body: sidebar + main content in a Row when sidebar is populated.
            if (sidebarSlot != null) {{
                Row(modifier = Modifier.fillMaxSize()) {{
                    SlotContent(
                        sidebarSlot.second,
                        Modifier.fillMaxHeight().wrapContentSize(),
                        traitName,
                        viewModel,
                        sidebarSlot.first
                    )
                    Column(modifier = Modifier.weight(1f).almadarSurfaceEnter("pageEnter", AlmadarEnterTiming.Page, replayKey = pageName)) {{
                        PageBody(traitName, mainContents, viewModel)
                    }}
                }}
            }} else {{
                Column(modifier = Modifier.fillMaxSize().almadarSurfaceEnter("pageEnter", AlmadarEnterTiming.Page, replayKey = pageName)) {{
                    PageBody(traitName, mainContents, viewModel)
                }}
            }}

            // HUD overlays pinned top/bottom.
            hudTopSlot?.let {{ (name, content) ->
                Box(modifier = Modifier.align(Alignment.TopCenter).fillMaxWidth()) {{
                    SlotContent(content, Modifier.fillMaxWidth(), traitName, viewModel, name)
                }}
            }}
            hudBottomSlot?.let {{ (name, content) ->
                Box(modifier = Modifier.align(Alignment.BottomCenter).fillMaxWidth()) {{
                    SlotContent(content, Modifier.fillMaxWidth(), traitName, viewModel, name)
                }}
            }}

            // Full-screen overlay(s).
            overlaySlots.forEach {{ (name, content) ->
                Box(
                    modifier = Modifier.fillMaxSize(),
                    contentAlignment = Alignment.Center
                ) {{
                    SlotContent(content, Modifier.wrapContentSize(), traitName, viewModel, name)
                }}
            }}

            // Floating layer: full page size, the content aligns itself; no pointer input so touches pass through.
            floatingSlots.forEach {{ (name, content) ->
                Box(modifier = Modifier.fillMaxSize()) {{
                    SlotContent(content, Modifier.fillMaxSize(), traitName, viewModel, name)
                }}
            }}

            // Toast notification.
            toastSlot?.let {{ (name, content) ->
                Box(modifier = Modifier.align(Alignment.TopEnd).padding(8.dp).almadarSurfaceEnter("toastEnter", AlmadarEnterTiming.Toast, replayKey = name)) {{
                    SlotContent(content, Modifier.wrapContentSize(), traitName, viewModel, name)
                }}
            }}
        }}
    }}

    // Modal dialog (centered).
    modalSlot?.let {{ (name, content) ->
        Dialog(onDismissRequest = {{
            // The state machine drives clearing — emit nothing here.
        }}) {{
            Box(modifier = Modifier.verificationWindowRoot()) {{
                SlotContent(content, Modifier.wrapContentSize(), traitName, viewModel, name)
            }}
        }}
    }}
}}

/** The slot entry replays when another trait or root pattern takes the slot (`useSlotEnterRestart`). */
private fun slotEnterKey(trait: String, content: JsonElement): String =
    trait + ":" + (((content as? JsonObject)?.get("type") as? JsonPrimitive)?.contentOrNull ?: "")

@Composable
private fun PageBody(
    traitName: String,
    mainContents: List<Pair<String, JsonElement>>,
    viewModel: OrbitalViewModel
) {{
    androidx.compose.foundation.layout.BoxWithConstraints(modifier = Modifier.fillMaxSize()) {{
        CompositionLocalProvider(LocalAlmadarPageHeight provides maxHeight) {{
            androidx.compose.foundation.layout.Column(modifier = Modifier.fillMaxWidth().verticalScroll(androidx.compose.foundation.rememberScrollState())) {{
                PageSlots(traitName, mainContents, viewModel)
            }}
        }}
    }}
}}

@Composable
private fun PageSlots(
    traitName: String,
    mainContents: List<Pair<String, JsonElement>>,
    viewModel: OrbitalViewModel
) {{
    when (mainContents.size) {{
        0 -> {{}}
        1 -> SlotContent(mainContents[0].second, Modifier.fillMaxWidth().almadarSlotEnter(mainContents[0].second, slotEnterKey(mainContents[0].first, mainContents[0].second)), mainContents[0].first, viewModel, "main")
        else -> Column(
            modifier = Modifier.fillMaxWidth().verificationContainer(VerificationIds.slot("main")),
            verticalArrangement = Arrangement.spacedBy(24.dp)
        ) {{
            mainContents.forEach {{ (name, content) ->
                SlotContent(content, Modifier.fillMaxWidth().almadarSlotEnter(content, slotEnterKey(name, content)), name, viewModel, "main", tagged = false)
            }}
        }}
    }}
}}
"#,
        app_name, start_route, pages_block, authenticated_page
    );

    GeneratedFile {
        path: "App.kt".to_string(),
        content,
    }
}

fn generate_generated_activity_file(_module: &OirModule) -> GeneratedFile {
    let content = r#"package generated

import android.content.pm.ApplicationInfo
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent

/**
 * Generated entry activity for the Android shell.
 *
 * Launch extras are honoured only in a debuggable build and read before the view model exists.
 * `-e ORBITAL_API_BASE_URL <url>` points the app at a server other than the compiled-in one.
 * `-e ORBITAL_AUTH_TOKEN <idToken>` sends that persona's token as `Authorization: Bearer`.
 * `-e ORBITAL_AUTH_EMULATOR_HOST <host:port>` points native sign-in at another Auth emulator.
 */
class GeneratedActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val debuggable = applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0
        if (debuggable) {
            DebugLaunch.apiBaseUrl = intent.getStringExtra("ORBITAL_API_BASE_URL")?.takeIf { it.isNotEmpty() }
            DebugLaunch.initialRoute = intent.getStringExtra("ORBITAL_INITIAL_ROUTE")?.takeIf { it.isNotEmpty() }
            DebugLaunch.authToken = intent.getStringExtra("ORBITAL_AUTH_TOKEN")?.takeIf { it.isNotEmpty() }
            DebugLaunch.authEmulatorHost = intent.getStringExtra("ORBITAL_AUTH_EMULATOR_HOST")?.takeIf { it.isNotEmpty() }
        }
        setContent {
            GeneratedApp()
        }
    }
}
"#
    .to_string();

    GeneratedFile {
        path: "GeneratedActivity.kt".to_string(),
        content,
    }
}

/// Bundle the schema's resolved form (Program B, §159: the in-app
/// `RuntimeKernel` mounts on-device, so it needs the same flattened
/// `OrbitalSchema` `orb verify`/`orb dev` resolve, with no compiler on
/// device) under `app/src/main/assets/`, where `AssetManager` reads it at
/// runtime.
fn generate_resolved_schema_file(schema: &OrbitalSchema) -> GeneratedFile {
    let content = orbital_core_eval::util::canonical_json::to_canonical_string(schema)
        .unwrap_or_else(|e| format!("{{\"error\": \"failed to serialize resolved schema: {e}\"}}"));
    GeneratedFile {
        path: "app/src/main/assets/resolved_schema.json".to_string(),
        content,
    }
}

/// The Kotlin leaf-renderer behind the shared `orbital_core` walker
/// ([`render_type`]). `context_name` names the `data class` a `Struct` field
/// declares; the declaration is HOISTED into `hoisted` (emitted before the
/// entity class) and the field references it by bare name — a Kotlin type
/// position cannot carry an inline class declaration. Nested structs extend
/// the name positionally (`{Entity}{Field}{Nested}…`), so sibling fields in a
/// shared context never collide. Kotlin maps `Number` to `Double`
/// and `Integer` to `Long`, and ignores the field-level `enum_values` sidecar (enums are
/// pre-rewritten to `OirType::Enum` at the field layer by `type_for_field`,
/// not handled here).
struct KotlinRenderer<'a> {
    context_name: String,
    hoisted: &'a std::cell::RefCell<Vec<String>>,
    names: &'a HoistedTypeNames,
}

impl TargetTypeRenderer for KotlinRenderer<'_> {
    type Out = String;

    fn string(&self, _enum_values: Option<&[String]>) -> String {
        "String".to_string()
    }
    fn number(&self) -> String {
        "Double".to_string()
    }
    fn integer(&self) -> String {
        "Long".to_string()
    }
    fn boolean(&self) -> String {
        "Boolean".to_string()
    }
    fn date(&self) -> String {
        "String".to_string()
    }
    fn json(&self) -> String {
        "kotlinx.serialization.json.JsonElement".to_string()
    }
    fn enum_ty(&self, name: &str, _enum_values: Option<&[String]>) -> String {
        let Some(members) = orbital_core_base::type_compat::literal_union_members(name) else {
            return split_to_pascal_case(name);
        };
        let decl = kotlin_enum_decl(&self.context_name, &members)
            .trim_end()
            .to_string();
        let mut hoisted = self.hoisted.borrow_mut();
        if !hoisted.contains(&decl) {
            hoisted.push(decl);
        }
        self.context_name.clone()
    }
    fn trait_ref(&self) -> String {
        "String".to_string()
    }
    fn sexpr(&self) -> String {
        "kotlinx.serialization.json.JsonElement".to_string()
    }
    fn type_ref(&self, name: &str) -> String {
        // The named declaration hoists at the top of Entities.kt from
        // `OirModule::named_types` (resolver-registered recursive aliases AND
        // Phase-3D nominalized anonymous shapes) — the field references it by
        // bare name, mirroring the TS shell (types.rs `type_ref`).
        orbital_core_base::type_compat::type_identifier(name)
    }
    fn row(&self, entity: &str) -> String {
        kotlin_entity_type(entity)
    }
    fn array(&self, _inner_ty: &OirType, inner: String) -> String {
        format!("List<{}>", inner)
    }
    fn map(&self, _key_ty: &OirType, key: String, _value_ty: &OirType, value: String) -> String {
        format!("Map<{}, {}>", key, value)
    }
    fn optional(&self, _inner_ty: &OirType, inner: String) -> String {
        format!("{}?", inner)
    }
    fn struct_ty(&self, fields: &[OirField], _additional: Option<&OirType>) -> String {
        let name = self.context_name.clone();
        let parts: Vec<String> = fields
            .iter()
            .map(|f| {
                let child = KotlinRenderer {
                    context_name: self.names.child(&name, &f.name),
                    hoisted: self.hoisted,
                    names: self.names,
                };
                let (inner_ty, optional) = f.effective_type();
                let t = render_type(&child, inner_ty, f.enum_values.as_deref());
                let opt = if optional { "?" } else { "" };
                format!(
                    "val {}: {}{}",
                    kotlin_identifier(&split_to_camel_case(&f.name)),
                    t,
                    opt
                )
            })
            .collect();
        // Kotlin refuses a data class with no property; a record with no member is a plain serializable class.
        self.hoisted.borrow_mut().push(if parts.is_empty() {
            format!("@Serializable\nclass {name}")
        } else {
            format!("@Serializable\ndata class {}({})", name, parts.join(", "))
        });
        name
    }
    fn union_ty(&self, variants: &[OirField]) -> String {
        if variants.is_empty() {
            return self.json();
        }
        let name = self.context_name.clone();
        // A sealed class, untagged on the wire: a hand-written serializer
        // tries each arm in declaration order. A struct arm is a @Serializable
        // data class of its fields; any other arm wraps its own type in `value`.
        let arms: Vec<(String, String, bool)> = variants
            .iter()
            .map(|v| {
                let variant_name = format!("{}{}", name, split_to_pascal_case(&v.name));
                match &v.field_type {
                    OirType::Struct {
                        fields,
                        additional: _additional,
                    } => {
                        let fields = fields
                            .iter()
                            .map(|f| {
                                let grandchild = KotlinRenderer {
                                    context_name: self.names.child(&variant_name, &f.name),
                                    hoisted: self.hoisted,
                                    names: self.names,
                                };
                                let (inner_ty, optional) = f.effective_type();
                                let t =
                                    render_type(&grandchild, inner_ty, f.enum_values.as_deref());
                                let opt = if optional { "?" } else { "" };
                                format!(
                                    "val {}: {}{}",
                                    kotlin_identifier(&split_to_camel_case(&f.name)),
                                    t,
                                    opt
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        let decl = format!(
                            "    @Serializable\n    data class {variant_name}({fields}) : {name}()"
                        );
                        (decl, format!("{name}.{variant_name}"), true)
                    }
                    other => {
                        let value_context = KotlinRenderer {
                            context_name: self.names.suffixed(&variant_name, "", "Value"),
                            hoisted: self.hoisted,
                            names: self.names,
                        };
                        let ty = render_type(&value_context, other, None);
                        let decl =
                            format!("    data class {variant_name}(val value: {ty}) : {name}()");
                        (decl, ty, false)
                    }
                }
            })
            .collect();
        let decls: Vec<String> = arms.iter().map(|(d, _, _)| d.clone()).collect();
        let decodes: Vec<String> = variants
            .iter()
            .zip(&arms)
            .map(|(v, (_, ty, is_struct))| {
                let variant_name = format!("{}{}", name, split_to_pascal_case(&v.name));
                let value = format!(
                    "json.decodeFromJsonElement(kotlinx.serialization.serializer<{ty}>(), element)"
                );
                let built = if *is_struct { value } else { format!("{name}.{variant_name}({value})") };
                format!("        try {{ return {built} }} catch (e: kotlinx.serialization.SerializationException) {{}} catch (e: IllegalArgumentException) {{}}")
            })
            .collect();
        let encodes: Vec<String> = variants
            .iter()
            .zip(&arms)
            .map(|(v, (_, ty, is_struct))| {
                let variant_name = format!("{}{}", name, split_to_pascal_case(&v.name));
                if *is_struct {
                    format!("            is {name}.{variant_name} -> json.encodeToJsonElement(kotlinx.serialization.serializer<{ty}>(), value)")
                } else {
                    format!("            is {name}.{variant_name} -> json.encodeToJsonElement(kotlinx.serialization.serializer<{ty}>(), value.value)")
                }
            })
            .collect();
        self.hoisted.borrow_mut().push(format!(
            "@Serializable(with = {name}Serializer::class)\nsealed class {name} {{\n{}\n}}\n\nobject {name}Serializer : kotlinx.serialization.KSerializer<{name}> {{\n    override val descriptor: kotlinx.serialization.descriptors.SerialDescriptor = kotlinx.serialization.json.JsonElement.serializer().descriptor\n\n    override fun deserialize(decoder: kotlinx.serialization.encoding.Decoder): {name} {{\n        val input = decoder as kotlinx.serialization.json.JsonDecoder\n        val json = input.json\n        val element = input.decodeJsonElement()\n{}\n        throw kotlinx.serialization.SerializationException(\"no {name} arm matches\")\n    }}\n\n    override fun serialize(encoder: kotlinx.serialization.encoding.Encoder, value: {name}) {{\n        val output = encoder as kotlinx.serialization.json.JsonEncoder\n        val json = output.json\n        output.encodeJsonElement(when (value) {{\n{}\n        }})\n    }}\n}}",
            decls.join("\n"),
            decodes.join("\n"),
            encodes.join("\n")
        ));
        name
    }

    // Classifications per `docs/Orbital_Type_Chain_Table.md` (Kotlin column)
    // as amended by Phase 3: Number→Double, Integer→Long (Faithful) and the String-carried
    // domains/date are Widening; Json is Lossy; `type_ref` is the bare
    // hoisted name — Faithful (Phase 3D: every entry's declaration, recursive
    // alias or nominalized anonymous shape, carries the full shape at the top
    // of Entities.kt); `scalar`→JsonPrimitive is Faithful (the closed
    // union, Phase 3); `node` is Widening — the json carrier preserves the
    // pattern-tree STRUCTURE, erasing only the pattern TYPE; sexpr is the
    // PERMANENT deliberate Lossy (config/knob-only, no entity-data
    // consequence — gaps §130 item 4); Struct and Union are Faithful (named
    // hoisted `@Serializable` data class / sealed class).
    fn classify_string(&self, _enum_values: Option<&[String]>) -> TypeMappingClass {
        TypeMappingClass::Faithful
    }
    fn classify_number(&self) -> TypeMappingClass {
        TypeMappingClass::Widening
    }
    fn classify_integer(&self) -> TypeMappingClass {
        TypeMappingClass::Faithful
    }
    fn classify_boolean(&self) -> TypeMappingClass {
        TypeMappingClass::Faithful
    }
    fn classify_date(&self) -> TypeMappingClass {
        TypeMappingClass::Widening
    }
    fn classify_json(&self) -> TypeMappingClass {
        TypeMappingClass::Lossy
    }
    fn classify_node(&self) -> TypeMappingClass {
        // The json carrier keeps the pattern tree's STRUCTURE and erases
        // only the pattern TYPE — Widening, not the json arm's Lossy. Typed
        // PatternNode codegen is deferred (rides on named_types).
        TypeMappingClass::Widening
    }
    fn classify_enum_ty(&self, _name: &str, _enum_values: Option<&[String]>) -> TypeMappingClass {
        TypeMappingClass::Faithful
    }
    fn classify_trait_ref(&self) -> TypeMappingClass {
        TypeMappingClass::Widening
    }
    fn classify_sexpr(&self) -> TypeMappingClass {
        // PERMANENT deliberate Lossy — sexprs are config/knob-only, never
        // entity data, so the erasure has no at-rest consequence (§130).
        TypeMappingClass::Lossy
    }
    fn classify_row(&self, _entity: &str) -> TypeMappingClass {
        // Pair decision with `row`: the entity's own data class carries the full shape.
        TypeMappingClass::Faithful
    }
    fn classify_type_ref(&self, _name: &str) -> TypeMappingClass {
        // Pair decision with `type_ref`: the bare name's declaration is
        // hoisted from `named_types` at the top of Entities.kt — Faithful
        // (Phase 3D; same flip TS always had).
        TypeMappingClass::Faithful
    }
    fn classify_array(&self, _inner_ty: &OirType, inner: TypeMappingClass) -> TypeMappingClass {
        inner
    }
    fn classify_map(
        &self,
        _key_ty: &OirType,
        key: TypeMappingClass,
        _value_ty: &OirType,
        value: TypeMappingClass,
    ) -> TypeMappingClass {
        key.meet(value)
    }
    fn classify_optional(&self, _inner_ty: &OirType, inner: TypeMappingClass) -> TypeMappingClass {
        inner
    }
    fn classify_struct_ty(
        &self,
        _fields: &[OirField],
        additional: Option<&OirType>,
    ) -> TypeMappingClass {
        if additional.is_some() {
            TypeMappingClass::Lossy
        } else {
            TypeMappingClass::Faithful
        }
    }
    fn classify_union_ty(&self, variants: &[OirField]) -> TypeMappingClass {
        // A named sealed class with @Serializable subtypes carries every
        // variant's structure — Faithful (the pair decision with `union_ty`).
        if variants.is_empty() {
            return self.classify_json();
        }
        TypeMappingClass::Faithful
    }
}

#[cfg(test)]
fn oir_type_to_kotlin(type_: &OirType, context_name: &str) -> String {
    let hoisted = std::cell::RefCell::new(Vec::new());
    render_type(
        &KotlinRenderer {
            context_name: context_name.to_string(),
            hoisted: &hoisted,
            names: &HoistedTypeNames::default(),
        },
        type_,
        None,
    )
}

/// Render an `OirType` and return the field type reference together with the
/// struct/union declarations hoisted along the way (emitted before the
/// entity class).
#[cfg(test)]
fn oir_type_to_kotlin_hoisted(type_: &OirType, context_name: &str) -> (String, Vec<String>) {
    let hoisted = std::cell::RefCell::new(Vec::new());
    let ty = render_type(
        &KotlinRenderer {
            context_name: context_name.to_string(),
            hoisted: &hoisted,
            names: &HoistedTypeNames::default(),
        },
        type_,
        None,
    );
    (ty, hoisted.into_inner())
}

/// Classify an `OirType` under the Kotlin renderer's faithfulness table
/// (Phase-1 metadata; the classification never alters rendered output).
pub fn classify_oir_type(type_: &OirType) -> TypeMappingClass {
    let hoisted = std::cell::RefCell::new(Vec::new());
    classify_type(
        &KotlinRenderer {
            context_name: "Ctx".to_string(),
            hoisted: &hoisted,
            names: &HoistedTypeNames::default(),
        },
        type_,
        None,
    )
}

/// [`TargetLiteralRenderer`] leaves for a field's `default` value. Struct/map/
/// json/node/scalar defaults decline via the trait's default `object() ->
/// None` — no Kotlin literal syntax for an arbitrary object today, so no
/// default is emitted rather than a fabricated `emptyMap()`/`{}` that would
/// silently misrepresent the declared shape.
struct KotlinLiteral<'a> {
    union_name: &'a str,
}

impl TargetLiteralRenderer for KotlinLiteral<'_> {
    type Out = String;

    fn null(&self) -> String {
        "null".to_string()
    }
    fn bool(&self, b: bool) -> String {
        b.to_string()
    }
    fn integer(&self, i: i64) -> String {
        format!("{i}L")
    }
    /// Always carries a decimal point — Rust's `f64` `Display` prints a whole
    /// number like `1.0` as `"1"`, which Kotlin would then infer as `Int`,
    /// not `Double`.
    fn number(&self, n: f64) -> String {
        let s = n.to_string();
        if s.contains('.') || s.contains('e') || s.contains('E') {
            s
        } else {
            format!("{s}.0")
        }
    }
    fn node_text(&self, s: &str) -> Option<String> {
        Some(format!(
            "kotlinx.serialization.json.JsonPrimitive({})",
            self.string(s)
        ))
    }
    fn string(&self, s: &str) -> String {
        format!("\"{}\"", escape_double_quoted(s))
    }
    /// `enum_name` is already the Kotlin enum class name (`type_for_field`
    /// builds it via `enum_class_name`, already `split_to_pascal_case`
    /// pieces); only `member` needs the same transform `generate_entity`
    /// applies to each variant name.
    fn enum_member(&self, enum_name: &str, member: &str) -> String {
        let enum_name = match orbital_core_base::type_compat::literal_union_members(enum_name) {
            Some(_) => self.union_name,
            None => enum_name,
        };
        format!("{}.{}", enum_name, kotlin_enum_member(member))
    }
    fn array(&self, items: Vec<String>) -> String {
        format!("listOf({})", items.join(", "))
    }
    fn map(&self, entries: Vec<(String, String)>) -> Option<String> {
        let pairs: Vec<String> = entries
            .into_iter()
            .map(|(k, v)| format!("{} to {v}", self.string(&k)))
            .collect();
        Some(format!("mapOf({})", pairs.join(", ")))
    }
    fn union_arm(&self, arm: &str, inner: String) -> String {
        self.union_arm_in(None, arm, inner)
    }
    fn union_arm_in(&self, owner: Option<&str>, arm: &str, inner: String) -> String {
        format!(
            "{0}.{0}{1}({inner})",
            owner.unwrap_or(self.union_name),
            split_to_pascal_case(arm)
        )
    }
}

const KOTLIN_KEYWORDS: &[&str] = &[
    "as",
    "break",
    "class",
    "continue",
    "do",
    "else",
    "false",
    "for",
    "fun",
    "if",
    "in",
    "interface",
    "is",
    "null",
    "object",
    "package",
    "return",
    "super",
    "this",
    "throw",
    "true",
    "try",
    "typealias",
    "typeof",
    "val",
    "var",
    "when",
    "while",
];

fn kotlin_identifier(s: &str) -> String {
    sanitize_identifier(s, KOTLIN_KEYWORDS)
}

/// Turn a Kotlin identifier suffix like `data-grid` into a valid `SCREAMING_SNAKE`
/// companion-object constant name segment (`DATA_GRID`).
fn kotlin_constant_suffix(pattern_name: &str) -> String {
    pattern_name.replace('-', "_").to_uppercase()
}

/// Kotlin triple-quoted raw strings treat `$` as template interpolation —
/// the only character JSON fixture content can contain that a raw string
/// doesn't pass through literally, so it's the only one escaped.
fn kotlin_raw_string_escape(s: &str) -> String {
    s.replace('$', "${'$'}")
}

/// Width in dp of the one phone content column every pattern snapshot is
/// laid out in: a 390dp device minus 16dp horizontal padding per side.
const PATTERN_SNAPSHOT_COLUMN_WIDTH: u32 = 358;

/// Android-only snapshots beyond the shared one-per-pattern fixtures: (snapshot name, pattern, props JSON whose
/// `src` is the staged-asset marker, asset suffix, asset MIME type, asset body). `image-svg` renders `image` from a local `.svg`
/// file so the Coil SVG decoder (G-PATTERN-SYNC-029) is proven by pixels; the shared `image` fixture stays an
/// iOS-compatible plain string source. Coil 2 has no data-URI fetcher, so the asset is staged to a temp file.
pub const ANDROID_EXTRA_SNAPSHOTS: &[(&str, &str, &str, &str, &str, &str)] = &[(
    "image-svg",
    "image",
    r#"{"type":"image","alt":"svg","src":"__ASSET_URI__","aspect":"16/9","fit":"contain"}"#,
    ".svg",
    "image/svg+xml",
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 60" width="120" height="60"><rect width="120" height="60" fill="#2563eb"/><circle cx="60" cy="30" r="22" fill="#f59e0b"/></svg>"##,
)];

/// Program C wave C4 (`docs/Almadar_Compiler_Gaps.md` §157) render gate: one
/// Robolectric+Roborazzi `@Test` per non-deferred pattern, decoding its
/// fixture (`crate::pack::pack().fixtures`, generated by `almadar-sync
/// pattern-fixtures`) and snapshotting `CorePatternRegistry.get(...)`'s
/// Compose output via `captureRoboImage`. Fixtures are embedded as
/// companion-object raw-string constants (compile-time, same "no reaching
/// outside the crate" contract `embed.rs` uses elsewhere) rather than
/// runtime asset resources — Robolectric runs on the JVM directly, with no
/// APK/asset-bundling step to exercise.
fn generate_pattern_snapshot_test_file() -> GeneratedFile {
    let mut test_methods = String::new();
    let mut constants = String::new();
    for (name, content) in crate::pack::pack().fixtures.iter() {
        let method_name = format!("test_{}", name.replace('-', "_"));
        let const_name = format!("FIXTURE_{}", kotlin_constant_suffix(name));
        let escaped_name = escape_double_quoted(name);
        test_methods.push_str(&format!(
            "    @Test\n    fun {method_name}() {{ assertPatternSnapshot(\"{escaped_name}\", \"{escaped_name}\", {const_name}) }}\n\n"
        ));
        constants.push_str(&format!(
            "        const val {const_name}: String = \"\"\"{}\"\"\"\n",
            kotlin_raw_string_escape(content)
        ));
    }

    for (name, pattern, content, suffix, mime, asset) in ANDROID_EXTRA_SNAPSHOTS {
        let method_name = format!("test_{}", name.replace('-', "_"));
        let const_name = format!("EXTRA_{}", kotlin_constant_suffix(name));
        test_methods.push_str(&format!(
            "    @Test\n    fun {method_name}() {{ assertPatternSnapshot(\"{}\", \"{}\", stageAsset({const_name}, \"{}\", \"{}\", {const_name}_ASSET), awaitImages = true) }}\n\n",
            escape_double_quoted(name),
            escape_double_quoted(pattern),
            escape_double_quoted(suffix),
            escape_double_quoted(mime)
        ));
        constants.push_str(&format!(
            "        const val {const_name}: String = \"\"\"{}\"\"\"\n        const val {const_name}_ASSET: String = \"\"\"{}\"\"\"\n",
            kotlin_raw_string_escape(content),
            kotlin_raw_string_escape(asset)
        ));
    }

    let content = format!(
        r#"package generated

import android.os.Looper
import android.webkit.MimeTypeMap
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import com.github.takahirom.roborazzi.RoborazziOptions
import com.github.takahirom.roborazzi.captureRoboImage
import generated.patterns.core.CorePatternRegistry
import generated.patterns.core.LocalOrbitalCanvasTarget
import generated.patterns.core.OrbitalCanvasTarget
import kotlinx.serialization.json.Json
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * Program C wave C4 render gate — one snapshot per non-deferred pattern,
 * driven by the fixtures `almadar-sync pattern-fixtures` embeds. Generated;
 * never hand-edit — re-run `orbital compile --shell android`.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w390dp-h844dp")
class PatternSnapshotTests {{
    @get:Rule
    val composeTestRule = createComposeRule()

    /** Coil fetches and decodes off the main thread; pump the main looper until the bounded decode window has passed. */
    private fun awaitAsyncImages() {{
        repeat(ASYNC_IMAGE_POLLS) {{
            Thread.sleep(ASYNC_IMAGE_POLL_MS)
            shadowOf(Looper.getMainLooper()).idle()
            composeTestRule.waitForIdle()
        }}
    }}

    /** Writes an asset to a temp file and points the fixture's `src` at it. Robolectric's MimeTypeMap is empty (a device maps `.svg` itself), so the extension's MIME type is declared here and Coil reads it from the file name. */
    private fun stageAsset(fixtureJson: String, suffix: String, mime: String, body: String): String {{
        shadowOf(MimeTypeMap.getSingleton()).addExtensionMimeTypeMapping(suffix.removePrefix("."), mime)
        val file = java.io.File.createTempFile("almadar-snapshot-", suffix)
        file.writeText(body)
        file.deleteOnExit()
        return fixtureJson.replace(ASSET_URI_MARKER, file.toURI().toString())
    }}

    private fun assertPatternSnapshot(snapshotName: String, patternName: String, fixtureJson: String, awaitImages: Boolean = false) {{
        val props = Json.parseToJsonElement(fixtureJson)
        composeTestRule.setContent {{
            // One fixed-width column with intrinsic height (the iOS
            // `.sizeThatFits` equivalent). The 1.dp minimum height keeps a
            // pattern whose pre-C5 body renders nothing capturable:
            // Roborazzi's captureRoboImage throws IllegalStateException on a
            // zero-size node.
            Box(
                modifier = Modifier
                    .testTag(HOST_TAG)
                    .width(COLUMN_WIDTH_DP.dp)
                    .heightIn(min = 1.dp)
                    .background(Color.White)
            ) {{
                // A JVM test has no GPU surface: canvases are drawn once by the same Rust renderer into a bitmap.
                CompositionLocalProvider(LocalOrbitalCanvasTarget provides OrbitalCanvasTarget.Raster) {{
                    CorePatternRegistry.get(patternName)(props, Modifier, {{ _, _ -> }})
                }}
            }}
        }}
        if (awaitImages) awaitAsyncImages()
        composeTestRule.onNodeWithTag(HOST_TAG).captureRoboImage(
            "src/test/snapshots/$snapshotName.png",
            roborazziOptions = RoborazziOptions(
                // 0.01 = at most 1% of pixels may differ; on a component-sized
                // image that is a real change in a small atom, not jitter.
                compareOptions = RoborazziOptions.CompareOptions(changeThreshold = 0.01f)
            )
        )
    }}

{test_methods}    companion object {{
        /** Phone content column in dp (390dp device minus 16dp padding per side); the one width every pattern snapshot is laid out in. */
        const val COLUMN_WIDTH_DP: Int = {PATTERN_SNAPSHOT_COLUMN_WIDTH}
        const val HOST_TAG: String = "pattern-snapshot-host"
        const val ASSET_URI_MARKER: String = "__ASSET_URI__"
        const val ASYNC_IMAGE_POLLS: Int = 40
        const val ASYNC_IMAGE_POLL_MS: Long = 50
{constants}    }}
}}
"#
    );

    GeneratedFile {
        path: "app/src/test/kotlin/generated/PatternSnapshotTests.kt".to_string(),
        content,
    }
}

/// Pack sources under this prefix are the app's unit-test sources, not app sources.
const PACK_TESTS_PREFIX: &str = "bridge/tests/";

/// The pack's unit tests, copied into the generated app's test source set.
const BRIDGE_TEST_FILES: [&str; 2] = ["OrbitalAuthTest.kt", "CodeBlockBufferTest.kt"];

fn generate_bridge_test_files() -> Vec<GeneratedFile> {
    BRIDGE_TEST_FILES
        .iter()
        .map(|name| GeneratedFile {
            path: format!("app/src/test/kotlin/generated/patterns/core/{name}"),
            content: crate::pack::pack()
                .source(&format!("{PACK_TESTS_PREFIX}{name}"))
                .unwrap_or_else(|| panic!("the pack ships {PACK_TESTS_PREFIX}{name}"))
                .to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {

    use super::*;
    use orbital_core_base::ir::render_default;

    fn awaiting_module() -> OirModule {
        let mut module = OirModule::new("App", "1.0.0");
        let mut browse = orbital_core_base::ir::OirTrait::new("Browse");
        let mut load = orbital_core_base::ir::OirTransition {
            from: orbital_core_base::ir::OirTransitionFrom::Single("idle".into()),
            to: "loading".into(),
            event: "LOAD".into(),
            guard: None,
            effects: vec![],
            await_render: vec![],
        };
        load.await_render.push(orbital_core_base::ir::AwaitRender {
            trait_name: "Browse".into(),
            slot: "main".into(),
            skeleton: orbital_core_base::ir::SkeletonNode::Shape {
                shape: orbital_core_base::ir::SkeletonShape {
                    variant: "list".into(),
                    rows: Some(3),
                    columns: None,
                    fields: None,
                },
            },
        });
        browse.transitions.push(load);
        module.traits.push(browse);
        module
    }

    #[test]
    fn the_toast_slot_renders_its_pattern_and_the_modal_window_exposes_its_tags() {
        let app = generate_app_file(&awaiting_module()).content;
        let toast = &app[app.find("// Toast notification.").unwrap()..];
        let toast = &toast[..toast.find("// Modal dialog").unwrap_or(toast.len())];
        assert!(
            toast.contains(
                "SlotContent(content, Modifier.wrapContentSize(), traitName, viewModel, name)"
            ),
            "the toast draws the pattern the trait rendered (web parity), stamped by SlotContent"
        );
        assert!(
            !toast.contains("Snackbar"),
            "control: no text-only stand-in"
        );
        let modal = &app[app.find("// Modal dialog (centered).").unwrap()..];
        assert!(
            modal.contains("Box(modifier = Modifier.verificationWindowRoot())"),
            "a Dialog is its own window: its test tags need their own resource-id root"
        );
    }

    #[test]
    fn the_await_render_table_embeds_the_compilers_predictions() {
        let file = generate_await_renders_file(&awaiting_module());
        assert_eq!(file.path, "AwaitRenders.kt");
        assert!(
            file.content.contains(r#""requestTrait":"Browse""#),
            "{}",
            file.content
        );
        assert!(
            file.content.contains(r#""from":["idle"]"#),
            "{}",
            file.content
        );
        assert!(file
            .content
            .contains("fun matching(awaiting: KernelAwaitingTrait): List<AwaitRender>"));
        let mut modal = awaiting_module();
        modal.traits[0].transitions[0].await_render[0].slot = "modal".into();
        assert!(
            generate_await_renders_file(&modal)
                .content
                .contains("private val JSON = \"\"\"[]\"\"\""),
            "a portal slot never opens for a skeleton"
        );
    }

    #[test]
    fn the_view_model_paints_row_set_markers_through_the_kernel_resolver() {
        let vm = generate_view_model_file(&awaiting_module()).content;
        assert!(vm.contains("combine(_traitContent, _awaitingMain, _paintGeneration)"));
        assert!(
            vm.contains("combine(_uiSlots, _awaitingSlots, _paintGeneration)"),
            "a rows-changed repaint re-applies an equal render, so the paint generation re-resolves"
        );
        assert_eq!(
            vm.matches("k.resolvingRowSets(").count(),
            1,
            "control: one resolver call site, the stored content is never rewritten"
        );
        let bridge = include_str!("../renderers/compose/renderers/bridge/OrbitalKernelBridge.kt");
        assert!(bridge
            .contains("external fun nativeResolveRows(handle: Long, refJson: String): String?"));
        assert!(bridge.contains("fun resolvingRowSets(node: JsonElement): JsonElement"));
        assert!(
            vm.contains(
                "catch (e: KernelWireException) { errorStateNode(e.message ?: e.toString()) }"
            ),
            "a failed resolve paints the slot as an error-state, never an empty list"
        );
        assert!(
            vm.contains(r#"JsonObject(mapOf("type" to JsonPrimitive("error-state"), "message" to JsonPrimitive(message)))"#)
        );
        assert!(
            !bridge.contains("getOrDefault(JsonArray(emptyList()))"),
            "control: no failure becomes an empty list"
        );
    }

    #[test]
    fn the_view_model_shows_a_predicted_skeleton_only_after_the_busy_delay_and_clears_it_with_the_leg(
    ) {
        let vm = generate_view_model_file(&awaiting_module()).content;
        assert!(vm.contains(
            "if (!motion.awaitingSkeleton || legs == 0 || predicted.isEmpty()) return null"
        ));
        assert!(vm.contains("delay(motion.busyDelayMs.toLong())"));
        assert!(vm.contains(
            "val awaitToken = beginAwaiting(result.awaiting.flatMap { AwaitRenders.matching(it) }, result.serverLegs.size)"
        ));
        assert_eq!(
            vm.matches("endAwaitingLeg(awaitToken)").count(),
            3,
            "every leg's outcome ends its share"
        );
        assert!(vm.contains("it !in order && it !in content && it !in EMBEDDED_TRAITS"));
        let app = generate_app_file(&awaiting_module()).content;
        assert!(app.contains("val uiSlots by viewModel.slotsWithAwaiting.collectAsState()"));
        assert!(app.contains("val mainOrder by viewModel.mainOrderWithAwaiting.collectAsState()"));
        assert!(
            !app.contains("viewModel.uiSlots.collectAsState()"),
            "control: every slot read goes through the awaiting view"
        );
    }
    use orbital_core_base::ir::{
        OirEntity, OirEvent, OirField, OirPage, OirState, OirTrait, OirTraitBinding, OirValue,
    };
    use orbital_core_base::schema::{RestServiceDefInner, ServiceDefinition, ServiceRef};
    use orbital_core_base::slots::{slot_role as core_slot_role, SlotRole as CoreSlotRole};

    fn trait_rendering_main(name: &str, children: &[&str]) -> orbital_core_base::ir::OirTrait {
        use orbital_core_base::ir::{OirEffect, OirExpr, OirPattern, OirTransition, OirValue};
        let mut pattern = OirPattern::new("stack");
        pattern.config.insert(
            "children".to_string(),
            OirValue::Array(
                children
                    .iter()
                    .map(|c| OirValue::String(format!("@trait.{c}")))
                    .collect(),
            ),
        );
        let mut t = OirTrait::new(name);
        t.states.push(OirState::initial("idle"));
        let mut tr = OirTransition::new("idle", "idle", "INIT");
        tr.effects.push(OirExpr::effect(OirEffect::RenderUi {
            slot: "main".to_string(),
            pattern,
        }));
        t.transitions.push(tr);
        t
    }

    fn embedding_module() -> OirModule {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module
            .traits
            .push(trait_rendering_main("NoteAppLayout", &["NoteBrowseList"]));
        module
            .traits
            .push(trait_rendering_main("NoteBrowseList", &[]));
        module.traits.push(trait_rendering_main("PeerA", &[]));
        module.traits.push(trait_rendering_main("PeerB", &[]));
        module
    }

    /// Every `emit` is posted to the renderer kit's `AlmadarBus` before it reaches `onEmit`, so a
    /// renderer with an event-listen prop (code-block `onSetMode`) hears it — CodeBlock.tsx's bus listen.
    #[test]
    fn effect_handlers_post_every_emit_to_the_renderer_bus() {
        let content = generate_effect_handlers_file().content;
        assert!(content.contains("import generated.patterns.core.AlmadarBus"));
        let post = content
            .find("AlmadarBus.post(event, arr.getOrNull(2))")
            .expect("emit posts to the bus");
        let forward = content
            .find("onEmit(sourceTrait, event, arr.getOrNull(2))")
            .unwrap();
        assert!(post < forward);
    }

    #[test]
    fn embedded_trait_is_excluded_from_the_main_stack_but_kept_for_the_splice() {
        let vm = generate_view_model_file(&embedding_module()).content;
        assert!(vm.contains("EMBEDDED_TRAITS: Set<String> = setOf(\"NoteBrowseList\")"));
        assert!(!vm.contains("setOf(\"NoteAppLayout\""));
        let handlers = generate_effect_handlers_file().content;
        let index = handlers
            .find("traitContent.value = traitContent.value + (sourceTrait to content)")
            .unwrap();
        let guard = handlers
            .find("if (sourceTrait !in embeddedTraits) {")
            .unwrap();
        let append = handlers.find("if (sourceTrait !in mainOrder.value) mainOrder.value = mainOrder.value + sourceTrait").unwrap();
        assert!(
            index < guard && guard < append,
            "traitContent feeds the splice before the main-owner guard"
        );
        assert!(vm.contains(
            "EffectHandlers(_uiSlots, _traitContent, _mainOrder, _lastMainWriter, EMBEDDED_TRAITS,"
        ));
    }

    #[test]
    fn an_external_navigate_opens_outside_the_app_and_an_app_navigate_routes() {
        let handlers = include_str!("../runtime/EffectHandlers.kt.tpl");
        let vm = include_str!("../hosts/OrbitalViewModel.kt.tpl");
        assert!(handlers.contains("?.get(\"external\")?.jsonPrimitive?.booleanOrNull == true"));
        assert!(handlers.contains("onOpenExternal(path)"));
        assert!(
            handlers.contains("navController?.navigate(path)"),
            "control: an app navigate still routes"
        );
        assert!(vm.contains("android.content.Intent.ACTION_VIEW"));
    }

    #[test]
    fn module_without_embedding_has_an_empty_embedded_set_so_peers_stack() {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.traits.push(trait_rendering_main("PeerA", &[]));
        module.traits.push(trait_rendering_main("PeerB", &[]));
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains("EMBEDDED_TRAITS: Set<String> = emptySet()"));
    }

    #[test]
    fn host_splice_still_reads_trait_content_for_the_embedded_trait() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(vm.contains("val refContent = traitContent[ref] ?: return JsonNull"));
    }

    /// Kernel-mode shell: `os/` effects are never compiled into the generated client. They are
    /// unsupported here by design, and must stay out of the client-effect set the handlers cover.
    #[test]
    fn os_effects_are_not_silently_dropped_by_the_android_shell() {
        use orbital_core_base::ir::{OirEffect, OirExpr, OirTransition};
        let effect = OirEffect::os(
            orbital_core_base::os::OsOp::ReadFile,
            vec![OirExpr::string("/data/secret.txt")],
            None,
            None,
        );
        assert!(
            !orbital_core_base::effect_types::CLIENT_EFFECT_KINDS.contains(&effect.kind()),
            "os/ effects are server-side; the client handlers must not claim them"
        );
        let mut module = OirModule::new("OsApp", "1.0.0");
        let mut t = OirTrait::new("Files");
        t.states.push(OirState::initial("idle"));
        let mut tr = OirTransition::new("idle", "idle", "READ");
        tr.effects.push(OirExpr::effect(effect));
        t.transitions.push(tr);
        module.traits.push(t);
        let output = AndroidBackend::new().generate(&module);
        let all: String = output.files.iter().map(|f| f.content.as_str()).collect();
        assert!(
            !all.contains("secret.txt") && !all.contains("os/read-file"),
            "the shell runs kernel mode only: os/ is unsupported in generated code, never half-emitted"
        );
        let handlers = output
            .files
            .iter()
            .find(|f| f.path.starts_with("EffectHandlers."))
            .map(|f| f.content.as_str())
            .unwrap_or_default();
        assert!(!handlers.contains("os/"), "{handlers}");
    }

    #[test]
    fn test_backend_name() {
        let backend = AndroidBackend::new();
        assert_eq!(backend.name(), "android");
    }

    fn entities_file(module: &OirModule) -> String {
        AndroidBackend::new()
            .generate(module)
            .files
            .into_iter()
            .find(|f| f.path == "Entities.kt")
            .map(|f| f.content)
            .unwrap_or_default()
    }

    fn holder_module(alias: &str) -> OirModule {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.named_types.insert(
            alias.to_string(),
            OirType::Struct {
                additional: None,
                fields: vec![OirField::new("id", OirType::String)].into(),
            },
        );
        let mut holder = OirEntity::new("Holder");
        holder.fields.push(OirField::new(
            "claim",
            OirType::TypeRef {
                name: alias.to_string(),
            },
        ));
        module.entities.push(holder);
        module
    }

    #[test]
    fn a_record_with_no_member_is_a_plain_class_and_one_with_members_stays_a_data_class() {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.named_types.insert("Empty".to_string(), OirType::Struct { additional: None, fields: Vec::new().into() });
        let content = entities_file(&module);
        assert!(content.contains("@Serializable\nclass Empty"), "{content}");
        assert!(!content.contains("data class Empty"), "{content}");
        let control = entities_file(&holder_module("Claim"));
        assert!(control.contains("data class Claim(val id: String)"), "{control}");
    }

    #[test]
    fn a_union_arm_wrapping_a_hoisted_union_does_not_shadow_it_with_the_arm_class() {
        let inner = OirType::Union {
            variants: vec![
                OirField::new("string", OirType::String),
                OirField::new("number", OirType::Number),
            ]
            .into(),
        };
        let outer = OirType::Union {
            variants: vec![
                OirField::new("string", OirType::String),
                OirField::new(
                    "map",
                    OirType::map(OirType::String, OirType::optional(inner)),
                ),
            ]
            .into(),
        };
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.named_types.insert("Cell".to_string(), outer);
        let content = entities_file(&module);
        assert!(
            content.contains("data class CellMap(val value: Map<String, CellMapValue?>) : Cell()"),
            "{content}"
        );
        assert!(content.contains("sealed class CellMapValue {"), "{content}");
        assert!(
            content.contains("data class CellString(val value: String) : Cell()"),
            "control: a scalar arm is unchanged: {content}"
        );
    }

    #[test]
    fn a_named_map_alias_is_declared_as_a_typealias() {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.named_types.insert(
            "std-store::Row".to_string(),
            OirType::Map {
                key: Box::new(OirType::String),
                value: Box::new(OirType::String),
            },
        );
        let content = entities_file(&module);
        assert!(
            content.contains("typealias StdStoreRow = Map<String, String>"),
            "{content}"
        );
        let control = entities_file(&holder_module("std-foo::Bar"));
        assert!(
            !control.contains("typealias StdFooBar"),
            "control: a struct is declared, not aliased: {control}"
        );
    }

    #[test]
    fn a_behavior_qualified_alias_is_one_identifier_at_declaration_and_reference() {
        let content = entities_file(&holder_module("std-foo::Bar"));
        assert!(content.contains("data class StdFooBar("), "{content}");
        assert!(content.contains(": StdFooBar"), "{content}");
        assert!(!content.contains("::"), "{content}");
    }

    #[test]
    fn control_an_unqualified_alias_is_spelled_as_written() {
        let content = entities_file(&holder_module("Bar"));
        assert!(content.contains("data class Bar("), "{content}");
        assert!(content.contains(": Bar"), "{content}");
        assert!(!content.contains("StdFoo"), "{content}");
    }

    #[test]
    fn test_entities_declared_once_when_module_carries_same_named_clones() {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.entities.push(OirEntity::new("User"));
        module.entities.push(OirEntity::new("User"));
        assert_eq!(
            entities_file(&module).matches("data class User(").count(),
            1
        );
    }

    #[test]
    fn test_entities_keeps_distinct_names() {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.entities.push(OirEntity::new("User"));
        module.entities.push(OirEntity::new("UserProfile"));
        let content = entities_file(&module);
        assert_eq!(content.matches("data class User(").count(), 1);
        assert!(content.contains("data class UserProfile"));
    }

    fn payload_module() -> OirModule {
        use orbital_core_base::ir::{OirEvent, OirTrait, OirTypeMap};
        let mut module = OirModule::new("TestApp", "1.0.0");
        let mut t = OirTrait::new("Chunk");
        let mut listened = OirEvent::new("CHUNK");
        let mut schema = OirTypeMap::new();
        schema.insert("text".into(), OirType::String);
        schema.insert("size".into(), OirType::Number);
        schema.insert(
            "note".into(),
            OirType::Optional {
                inner: Box::new(OirType::String),
            },
        );
        listened.payload_schema = Some(schema);
        listened.payload_required_fields = ["text", "size"].into_iter().map(String::from).collect();
        let mut emitted = OirEvent::new("CHUNKED");
        let mut schema = OirTypeMap::new();
        schema.insert("count".into(), OirType::Integer);
        emitted.payload_schema = Some(schema);
        emitted.payload_required_fields = ["count"].into_iter().map(String::from).collect();
        t.events = vec![listened, emitted, OirEvent::new("RESET")];
        module.traits.push(t);
        module
    }

    fn lesson_types(alias: &str) -> OirModule {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.named_types.insert(alias.into(), OirType::Enum { name: "\"a\" | \"b\"".into() });
        module.named_types.insert(
            "LessonVisualization".into(),
            OirType::Struct {
                fields: vec![
                    OirField::new("type", OirType::Enum { name: "\"visualization\"".into() }),
                    OirField::optional("note", OirType::String),
                ]
                .into(),
                additional: None,
            },
        );
        module
    }

    fn entities_kt(module: &OirModule) -> String {
        AndroidBackend::new()
            .generate(module)
            .files
            .into_iter()
            .find(|f| f.path == "Entities.kt")
            .map(|f| f.content)
            .expect("Entities.kt")
    }

    #[test]
    fn an_inline_field_type_takes_a_name_the_program_does_not_declare() {
        let content = entities_kt(&lesson_types("LessonVisualizationType"));
        assert_eq!(content.matches("enum class LessonVisualizationType {").count(), 1, "the program's own type keeps its name, once: {content}");
        assert!(content.contains("enum class LessonVisualizationType2 {\n    @SerialName(\"visualization\")"), "{content}");
        assert!(content.contains("data class LessonVisualization(val type: LessonVisualizationType2, val note: String?)"), "the record reads the hoisted name: {content}");
        let control = entities_kt(&lesson_types("LessonVisualKind"));
        assert!(control.contains("enum class LessonVisualizationType {\n    @SerialName(\"visualization\")"), "control: a free name is unchanged: {control}");
        assert!(control.contains("data class LessonVisualization(val type: LessonVisualizationType, val note: String?)"), "{control}");
        assert!(!control.contains("LessonVisualizationType2"), "{control}");
    }

    #[test]
    fn an_entity_field_type_takes_a_name_the_program_does_not_declare_and_its_default_reads_it() {
        let module = |alias: &str| {
            let mut module = OirModule::new("TestApp", "1.0.0");
            module.named_types.insert(alias.into(), OirType::Enum { name: "\"x\" | \"y\"".into() });
            let mut lesson = OirEntity::new("Lesson");
            let mut kind = OirField::new("kind", OirType::Enum { name: "\"a\" | \"b\"".into() });
            kind.default = Some(OirValue::String("a".to_string()));
            lesson.fields.push(kind);
            module.entities.push(lesson);
            module
        };
        let content = entities_kt(&module("LessonKind"));
        assert_eq!(content.matches("enum class LessonKind {").count(), 1, "{content}");
        assert!(content.contains("val kind: LessonKind2 = LessonKind2.A"), "the field and its default read the free name: {content}");
        let control = entities_kt(&module("Other"));
        assert!(control.contains("val kind: LessonKind = LessonKind.A"), "control: {control}");
    }

    fn events_kt(module: &OirModule) -> String {
        AndroidBackend::new()
            .generate(module)
            .files
            .into_iter()
            .find(|f| f.path == "Events.kt")
            .map(|f| f.content)
            .unwrap_or_default()
    }

    #[test]
    fn events_file_declares_one_serializable_payload_per_event_with_sorted_fields() {
        let content = events_kt(&payload_module());
        assert!(content.starts_with("package generated\n"));
        assert!(
            content.contains("@Serializable\ndata class ChunkCHUNKPayload(\n    @SerialName(\"note\")\n    val note: String? = null,\n    @SerialName(\"size\")\n    val size: Double,\n    @SerialName(\"text\")\n    val text: String,\n)"),
            "{content}"
        );
        assert!(content.contains(
            "data class ChunkCHUNKEDPayload(\n    @SerialName(\"count\")\n    val count: Long,\n)"
        ));
    }

    #[test]
    fn a_trait_with_config_knobs_declares_one_serializable_config_with_defaults() {
        use orbital_core_base::ir::OirTrait;
        let mut module = OirModule::new("TestApp", "1.0.0");
        let mut t = OirTrait::new("Game");
        let knob = |ty| orbital_core_base::ir::OirConfigFieldType {
            field_type: ty,
            values: None,
        };
        let mut schema = orbital_core_base::ir::OirConfigSchema::new();
        schema.insert("running".into(), knob(OirType::Boolean));
        schema.insert("pointsPerKill".into(), knob(OirType::Number));
        schema.insert("label".into(), knob(OirType::String));
        t.declared_config_schema = Some(schema);
        let mut defaults = orbital_core_base::ir::OirObject::new();
        defaults.insert("running".into(), OirValue::Bool(true));
        defaults.insert("pointsPerKill".into(), OirValue::Number(10.0));
        t.declared_config_defaults = Some(defaults);
        module.traits.push(t);
        let content = events_kt(&module);
        assert!(
            content.contains("@Serializable\ndata class GameConfig(\n    @SerialName(\"label\")\n    val label: String? = null,\n    @SerialName(\"pointsPerKill\")\n    val pointsPerKill: Double = 10.0,\n    @SerialName(\"running\")\n    val running: Boolean = true,\n)"),
            "{content}"
        );
    }

    #[test]
    fn control_a_trait_without_config_declares_no_config() {
        assert!(!events_kt(&payload_module()).contains("ChunkConfig"));
    }

    #[test]
    fn control_a_void_event_and_a_traitless_module_declare_no_payload() {
        assert!(!events_kt(&payload_module()).contains("RESET"));
        assert!(!events_kt(&OirModule::new("TestApp", "1.0.0")).contains("data class"));
    }

    #[test]
    fn test_generate_produces_files() {
        let backend = AndroidBackend::new();
        let mut module = OirModule::new("TestApp", "1.0.0");
        let mut entity = OirEntity::new("User");
        entity.fields.push(OirField::new("email", OirType::String));
        module.entities.push(entity);

        let output = backend.generate(&module);
        let paths: Vec<_> = output.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"Entities.kt"));
        assert!(paths.contains(&"Services.kt"));
        assert!(paths.contains(&"ApiClient.kt"));
        assert!(paths.contains(&"OrbitalViewModel.kt"));
        assert!(paths.contains(&"EffectHandlers.kt"));
        assert!(paths.contains(&"patterns/PatternRenderer.kt"));
        assert!(paths.contains(&"patterns/core/FallbackRenderer.kt"));
        assert!(paths.contains(&"patterns/core/RenderersCommon.kt"));
        assert!(paths.contains(&"patterns/core/CorePatternRegistry.kt"));
        assert!(paths.contains(&"patterns/core/atoms/button.kt"));
        assert!(paths.contains(&"patterns/core/atoms/typography.kt"));
        assert!(paths.contains(&"patterns/core/molecules/page_header.kt"));
        assert!(paths.contains(&"App.kt"));
        assert!(paths.contains(&"GeneratedActivity.kt"));
    }

    #[test]
    fn test_generate_omits_resolved_schema_without_one() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        assert!(!output
            .files
            .iter()
            .any(|f| f.path == "app/src/main/assets/resolved_schema.json"));
    }

    #[test]
    fn the_language_bundle_ships_as_an_asset_only_when_attached() {
        let module = OirModule::new("TestApp", "1.0.0");
        let with = AndroidBackend::new()
            .with_language("{\"language\":1}".into())
            .generate(&module);
        let asset = with
            .files
            .iter()
            .find(|f| f.path == "app/src/main/assets/language.json")
            .expect("language.json");
        assert_eq!(asset.content, "{\"language\":1}");
        let without = AndroidBackend::new().generate(&module);
        assert!(
            !without
                .files
                .iter()
                .any(|f| f.path == "app/src/main/assets/language.json"),
            "control: no bundle attached, no asset"
        );
    }

    #[test]
    fn test_generate_with_resolved_schema_emits_resource_file() {
        let schema = orbital_core_base::schema::parse_schema(r#"{"name":"Test","orbitals":[]}"#)
            .expect("minimal schema parses");
        let backend = AndroidBackend::new().with_resolved_schema(schema);
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let resource = output
            .files
            .iter()
            .find(|f| f.path == "app/src/main/assets/resolved_schema.json")
            .expect("resolved_schema.json not emitted");
        let round_tripped: orbital_core_base::schema::types::OrbitalSchema =
            serde_json::from_str(&resource.content).expect("emitted content is valid JSON");
        assert_eq!(round_tripped.name, "Test");
    }

    #[test]
    fn test_registry_file_contains_fallback_and_known_patterns() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let registry = output
            .files
            .iter()
            .find(|f| f.path == "patterns/core/CorePatternRegistry.kt")
            .unwrap();
        assert!(registry.content.contains("object CorePatternRegistry"));
        assert!(registry.content.contains("FallbackRenderer"));
        assert!(registry.content.contains("\"button\" to"));
        assert!(registry.content.contains("\"typography\" to"));
        assert!(registry.content.contains("\"card\" to"));
    }

    /// C0 (§157): a release build must never show the fallback placeholder to
    /// a real user, and a debug build must log the unsupported pattern once
    /// (not once per recomposition). `BuildConfig.DEBUG` is not reachable from
    /// the fixed `generated` package (the app's namespace is a runtime
    /// template value), so debuggability comes off the manifest flag instead.
    #[test]
    fn fallback_renderer_is_debug_only_and_logs_once() {
        let file = generate_fallback_renderer_file();
        assert!(file.content.contains("ApplicationInfo.FLAG_DEBUGGABLE"));
        assert!(file.content.contains("if (!isDebug) return"));
        assert!(file
            .content
            .contains("loggedFallbackPatterns.add(patternName)"));
        assert!(file
            .content
            .contains("Log.w(\"Orbital\", \"Unsupported pattern: $patternName\")"));
    }

    #[test]
    fn test_native_renderer_files_generated() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let paths: Vec<_> = output.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"patterns/core/atoms/button.kt"));
        assert!(paths.contains(&"patterns/core/atoms/typography.kt"));
        assert!(paths.contains(&"patterns/core/organisms/stat_card.kt"));
        assert!(paths.contains(&"patterns/core/molecules/page_header.kt"));
        assert!(paths.contains(&"patterns/core/molecules/flex.kt"));
    }

    #[test]
    fn test_registry_uses_native_renderers() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let registry = output
            .files
            .iter()
            .find(|f| f.path == "patterns/core/CorePatternRegistry.kt")
            .unwrap();
        assert!(registry.content.contains("ButtonRenderer("));
        assert!(registry.content.contains("TextRenderer("));
        assert!(registry.content.contains("StatCardRenderer("));
        assert!(registry.content.contains("PageHeaderRenderer("));
        // All non-deferred patterns now have native renderers; FallbackRenderer is only the default branch.
        assert!(registry.content.contains("FallbackRenderer(patternName"));
    }

    #[test]
    fn test_gpu_bridge_files_are_generated() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let paths: Vec<_> = output.files.iter().map(|f| f.path.as_str()).collect();
        assert!(
            paths.contains(&"patterns/core/bridge/OrbitalGameBridge.kt"),
            "OrbitalGameBridge.kt must be generated"
        );
        assert!(
            paths.contains(&"patterns/core/bridge/OrbitalGameCanvas.kt"),
            "OrbitalGameCanvas.kt must be generated"
        );
        let bridge = output
            .files
            .iter()
            .find(|f| f.path == "patterns/core/bridge/OrbitalGameBridge.kt")
            .unwrap();
        assert!(bridge.content.contains("external fun nativeInit"));
        assert!(bridge.content.contains("external fun nativeRender"));
        assert!(bridge.content.contains("OrbitalGameSurfaceView"));
        assert!(bridge
            .content
            .contains("System.loadLibrary(\"orbital_ffi\")"));
    }

    #[test]
    fn test_registry_routes_canvas_patterns_to_gpu_renderer() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let registry = output
            .files
            .iter()
            .find(|f| f.path == "patterns/core/CorePatternRegistry.kt")
            .unwrap();
        // The three canvas aliases must all route to GameCanvas2dRenderer (GPU path).
        assert!(
            registry.content.contains("\"canvas\" to"),
            "canvas pattern must be routed in CorePatternRegistry"
        );
        assert!(
            registry.content.contains("\"game-canvas\" to"),
            "game-canvas pattern must be routed in CorePatternRegistry"
        );
        assert!(
            registry.content.contains("\"game-canvas-2d\" to"),
            "game-canvas-2d pattern must be routed in CorePatternRegistry"
        );
        assert!(
            registry.content.contains("GameCanvas2dRenderer("),
            "canvas patterns must delegate to GameCanvas2dRenderer"
        );
    }

    #[test]
    fn a_nullable_number_field_renders_one_optional() {
        let mut entity = OirEntity::new("Rec");
        entity
            .fields
            .push(OirField::optional("v", OirType::optional(OirType::Number)));
        entity.fields.push({
            let mut f = OirField::new("n", OirType::Number);
            f.default = Some(OirValue::Number(1.0));
            f
        });
        let content = generate_entity(&entity);
        assert!(content.contains("val v: Double? = null"), "{content}");
        assert!(!content.contains("Double??"), "{content}");
        assert!(content.contains("val n: Double = 1"), "{content}");
    }

    #[test]
    fn test_entity_with_enum_and_defaults() {
        let mut entity = OirEntity::new("Task");
        entity.fields.push(OirField::new("title", OirType::String));
        entity.fields.push({
            let mut f = OirField::new("priority", OirType::String);
            f.enum_values = Some(vec!["low".to_string(), "high".to_string()]);
            f
        });
        entity.fields.push({
            let mut f = OirField::new("completed", OirType::Boolean);
            f.default = Some(OirValue::Bool(false));
            f
        });
        entity.fields.push({
            let mut f = OirField::new(
                "tags",
                OirType::Array {
                    inner: Box::new(OirType::String),
                },
            );
            f.required = false;
            f
        });

        let content = generate_entity(&entity);
        assert!(content.contains("enum class TaskPriority"));
        assert!(content.contains("@SerialName(\"low\")\n    Low"));
        assert!(content.contains("@SerialName(\"high\")\n    High"));
        assert!(content.contains("val completed: Boolean = false"));
        assert!(content.contains("val tags: List<String>? = null"));
    }

    /// `OrbitalApi` speaks the ONE canonical route (`ClientKernel`/
    /// `http.rs::send_request`'s own `/api/orbitals/{orbital}/events`), never
    /// the retired per-trait `/api/<kebab-trait>/events` path.
    #[test]
    fn api_client_posts_canonical_orbital_route() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_api_client_file(&module).content;
        assert!(content.contains("class OrbitalApi(baseUrl: String)"));
        assert!(content.contains(
            "suspend fun postServerLeg(orbital: String, request: KernelServerLeg): Result<String>"
        ));
        assert!(content.contains(r#"url("$baseUrl/api/orbitals/$orbital/events")"#));
        assert!(content.contains("fun openLivePush(onItem: (LiveBroadcastItem) -> Unit)"));
        assert!(content.contains(r#"Request.Builder().url("$baseUrl/api/events")"#));
        assert!(!content.contains("/api/$path/events"));
        assert!(!content.contains("traitPaths"));
    }

    #[test]
    fn test_view_model_generated() {
        let _backend = AndroidBackend::new();
        let mut module = OirModule::new("TestApp", "1.0.0");
        let mut page = OirPage::new("Home", "/");
        page.traits.push(OirTraitBinding::new("HomeLifecycle"));
        module.pages.push(page);

        let content = generate_view_model_file(&module).content;
        assert!(content.contains("class OrbitalViewModel"));
        assert!(content.contains("fun initTrait"));
        assert!(content.contains("fun sendEvent"));
        assert!(content.contains("BASE_URL"));
    }

    /// `OrbitalViewModel` owns exactly one `OrbitalKernel` handle (never a
    /// second parallel dispatch path) and its `sendEvent` drives dispatch
    /// through it, mirroring `ClientKernel::dispatch`'s mode circuit —
    /// every mode posts the server leg the kernel produced (a `local`
    /// seed only has one when its cascade reached a server-bound trait).
    #[test]
    fn view_model_owns_kernel_handle() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains("private var kernel: OrbitalKernel? = null"));
        assert!(content.contains("kernelCalls.withLock { withContext(Dispatchers.Default) { k.dispatch(trait, entityId, event, payloadJson) } }"));
        assert!(
            content.contains("} catch (failure: KernelWireException) {"),
            "a dispatch the kernel answers badly fails typed"
        );
        assert!(content.contains("KernelDispatchMode.hybridClientOnly ->"));
        assert!(content.contains("KernelDispatchMode.runtimeOptimistic ->"));
        assert!(content.contains("KernelDispatchMode.persistedAwaited ->"));
    }

    /// `resolved_schema.json` is read off the main thread (`Dispatchers.IO`)
    /// before `OrbitalKernel.create` runs, and the kernel's own client id is
    /// a per-launch UUID (same identity today's live-broadcast dedup key
    /// already uses).
    #[test]
    fn view_model_loads_resolved_schema_off_main_thread() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains("viewModelScope.launch(Dispatchers.IO) {"));
        assert!(content.contains(r#"app.assets.open(RESOLVED_SCHEMA_ASSET).use"#));
        assert!(content.contains(
            "val created = OrbitalKernel.createFromFile(schemaFile.absolutePath, clientId)"
        ));
        let install = content
            .find("OrbitalKernel.installLanguage(language)")
            .expect("the bundled language is installed");
        let create = content
            .find("OrbitalKernel.createFromFile(")
            .expect("kernel created");
        assert!(
            install < create,
            "the language is installed before the kernel mounts"
        );
        assert!(
            content.contains("${OrbitalKernel.initError}"),
            "a refused init says why"
        );
        assert!(content.contains("private val clientId = UUID.randomUUID().toString()"));
        assert!(content.contains("withContext(Dispatchers.Main) {"));
    }

    /// A dispatch that produces no server leg (a plain local `set`, or a
    /// cascade with no server-only effect) must never call `postServerLeg` —
    /// `sendEvent` only posts the legs `result.serverLegs` carries.
    #[test]
    fn view_model_posts_server_leg_only_when_present() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains("for (routed in result.serverLegs) {"));
    }

    /// `hybridClientOnly` (a `local` seed) posts only the leg the kernel produced
    /// for its cascade's server-bound traits; a `local` seed with no leg posts
    /// nothing (the empty `serverLegs` loop).
    #[test]
    fn view_model_hybrid_local_posts_only_its_cascade_leg() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        let start = content
            .find("KernelDispatchMode.hybridClientOnly -> {")
            .expect("missing hybridClientOnly arm");
        let end = content[start..]
            .find("KernelDispatchMode.runtimeOptimistic ->")
            .expect("missing runtimeOptimistic arm");
        let arm = &content[start..start + end];
        assert!(arm.contains("for (routed in result.serverLegs) {"));
        assert!(arm.contains("postServerLegAndFold(trait, routed.orbital, routed.leg, result.alreadyDelivered, result.snapshot, result.seed.event)"));
        assert!(arm.contains("posting cascade server leg for local seed"));
    }

    /// A rejected/undecodable/failed server leg restores the pre-dispatch
    /// snapshot (`kernel.restore`) and folds the restored state back into
    /// `_states` — `RuntimeOptimistic`'s rollback path
    /// (`ClientKernel::dispatch`'s own restore-on-failure branches).
    #[test]
    fn view_model_restores_on_server_error() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains("suspend fun restore(error: String) {"));
        assert!(content.contains("k.restore(requestTrait, null, snapshot)"));
        assert!(
            content.contains("_states.value = _states.value + (requestTrait to snapshot.state)")
        );
        assert!(content.contains(
            ".onFailure { throwable ->\n                restore(throwable.message ?: throwable.toString())"
        ));
    }

    /// Applying a server response dedupes against `alreadyDelivered` (the
    /// pairs `kernel.dispatch` already realized locally) — the rewrite of
    /// the retired `emittedEvents` re-dispatch loop.
    #[test]
    fn view_model_applies_server_response_with_echo_dedup() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains("applied.applied.forEach { pair ->"));
        assert!(!content.contains("response.emittedEvents?.forEach"));
        assert!(!content.contains("sendEvent(trait, ev.event, ev.payload)"));
    }

    /// `launch` per event runs dispatches concurrently on the Default pool, and the
    /// kernel's server-leg collector is per handle: one dispatch drained another's
    /// persist, so a `persistedAwaited` INIT reported no server leg (G-ORB-163).
    #[test]
    fn view_model_serializes_every_kernel_call_that_drives_a_cascade() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains("private val kernelCalls = Mutex()"));
        assert!(vm.contains(
            "kernelCalls.withLock { withContext(Dispatchers.Default) { k.dispatch(trait, entityId, event, payloadJson) } }"
        ));
        assert!(vm.contains(
            "Result.success(kernelCalls.withLock { k.applyServerResponse(raw, alreadyDelivered) })"
        ));
        assert!(vm.contains(
            "foldResponse(kernelCalls.withLock { k.restore(requestTrait, null, snapshot) })"
        ));
        // Control: the unlocked dispatch spelling is gone.
        assert!(!vm.contains("val result = withContext(Dispatchers.Default) { k.dispatch("));
        assert!(!vm.contains("= k.applyServerResponse("));
    }

    /// An unresolved `@trait.X` scalar `children` ref splices to `JsonNull`, which
    /// `JsonElement.children()` reads as a primitive child and renders as a
    /// `{type:"null"}` node ("Unsupported pattern: null").
    #[test]
    fn splice_drops_a_scalar_children_ref_that_resolves_to_null() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        let start = vm.find("private fun spliceChildren(").unwrap();
        let body = &vm[start..start + vm[start..].find("private fun spliceProp(").unwrap()];
        assert!(body.contains("takeIf { it !is JsonNull } ?: JsonArray(emptyList())"));
        // Control: the array path still drops an unresolved ref and keeps resolved ones.
        assert!(body.contains("val refContent = traitContent[ref] ?: continue"));
        assert!(body.contains("out.add(spliceContent(refContent, traitContent, ref, seen + ref))"));
    }

    /// `INITIAL_STATES` must carry a declared initial state for every trait —
    /// seeded before the kernel's own snapshot lands.
    #[test]
    fn view_model_initial_states_table_has_every_trait() {
        let mut module = OirModule::new("TestApp", "1.0.0");
        let mut with_init = OirTrait::new("NoteAppLayout");
        with_init.states.push(OirState::new("editing"));
        with_init.states.push(OirState::initial("browsing"));
        with_init.events.push(OirEvent::new("INIT"));
        module.traits.push(with_init);
        let mut without_init = OirTrait::new("FavoritesLayout");
        without_init.states.push(OirState::initial("idle"));
        module.traits.push(without_init);

        let content = generate_view_model_file(&module).content;
        assert!(content.contains(r#""NoteAppLayout" to "browsing""#));
        assert!(content.contains(r#""FavoritesLayout" to "idle""#));
        // Only the trait that declares INIT auto-dispatches it.
        assert!(content.contains(r#"TRAITS_WITH_INIT: Set<String> = setOf("NoteAppLayout")"#));
    }

    /// With no declared REST service, the default `BASE_URL` must be the
    /// Android emulator's host-loopback alias (`10.0.2.2`), never
    /// `localhost` — the emulator's own network namespace makes
    /// `localhost` resolve to the emulator itself, not the host machine
    /// running the dev server.
    #[test]
    fn view_model_default_base_url_is_emulator_alias() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains(r#"BASE_URL = "http://10.0.2.2:3030""#));
    }

    /// The server-leg route addresses the orbital the kernel reports on the
    /// dispatch wire (`result.orbital`); no orbital name is baked.
    #[test]
    fn server_leg_route_comes_from_the_dispatch_wire_orbital() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        assert_eq!(
            vm.matches("postServerLegAndFold(trait, routed.orbital, routed.leg,")
                .count(),
            3,
            "the local-seed, optimistic and persisted legs all post to the wire orbital"
        );
        assert!(vm.contains("api.postServerLeg(orbital, leg)"));
        // Control: no baked orbital constant survives.
        assert!(!vm.contains("ORBITAL_NAME"));
        let bridge = include_str!("../renderers/compose/renderers/bridge/OrbitalKernelBridge.kt");
        assert!(bridge.contains("typealias KernelDispatchResult = KernelDispatchWire"));
        assert!(
            !bridge.contains("orbital = wire.orbital,"),
            "control: the bridge no longer copies the wire field by field"
        );
    }

    /// `initAllTraits` must fire `INIT` for every `TRAITS_WITH_INIT` member once,
    /// at app mount, and await the kernel first — the per-page `initTrait`
    /// must NOT also dispatch it (a second dispatch would double-init a
    /// page's own trait every navigation).
    #[test]
    fn view_model_has_init_all_traits_and_page_mount_only_seeds() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains("fun initAllTraits"));
        assert!(content.contains("kernelReady.await()"));
        assert!(content.contains("TRAITS_WITH_INIT.forEach"));
        assert!(
            !content.contains("if (TRAITS_WITH_INIT.contains(trait))"),
            "initTrait must no longer conditionally dispatch INIT itself"
        );
    }

    /// The mount is declared before the first `INIT` fires (mirrors
    /// `ClientCore::init_all_traits_blocking`), so a seed one trait's INIT
    /// emits is held until its receiver's own INIT instead of being dropped.
    #[test]
    fn init_all_traits_declares_the_mount_before_any_init() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        let remount = content
            .find("kernel?.remount(TRAITS_WITH_INIT)")
            .expect("initAllTraits must declare the mount");
        let first_init = content.find(r#"sendEvent(trait, "INIT")"#).unwrap();
        assert!(remount < first_init, "remount must precede the INIT loop");
    }

    /// Every `clientEffectsByTrait` entry's `effect` must be routed through the
    /// shared `EffectHandlers` instance, attributed by its own `traitName`
    /// — never the retired content-embedded `sourceTrait`.
    #[test]
    fn view_model_routes_client_effects_through_effect_handlers() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains("private val effectHandlers = EffectHandlers("));
        assert!(content.contains("response.clientEffectsByTrait.orEmpty().forEach { entry ->"));
        assert!(content.contains("effectHandlers.apply(entry.effect, entry.traitName)"));
        assert!(
            !content.contains("obj[\"traitName\"]"),
            "control: the entry is read through its generated model, not by key"
        );
        // The "emit" client effect still routes through onEmit == sendEvent
        // (CLIENT_EFFECT_KINDS coverage; the kernel never actually produces it).
        assert!(content.contains("trait, event, payload -> sendEvent(trait, event, payload)"));
    }

    /// A transport/dispatch failure (network error, blocked cleartext,
    /// timeout, an unready kernel, …) must never be silent: every failure
    /// path logs via `android.util.Log.e` and surfaces through
    /// `_notifications` — the same channel a `success: false` response uses.
    #[test]
    fn view_model_logs_and_surfaces_send_event_failures() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains(r#"android.util.Log.e("Orbital", "dispatch failed: trait=$trait event=$event error=$err")"#));
        assert!(content.contains(r#"_notifications.emit("Event failed ($trait/$event): $err")"#));
        assert!(content.contains(".onFailure { throwable ->"));
        assert!(content.contains(r#"android.util.Log.e("Orbital", "postServerLeg failed: trait=$requestTrait event=${leg.event}", throwable)"#));
    }

    /// `traitContent` indexes render-ui content by its SOURCE trait
    /// (`sourceTrait` on the wire) — the `@trait.X` resolution index.
    #[test]
    fn view_model_exposes_trait_content_flow() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains(
            "private val _traitContent = MutableStateFlow<Map<String, JsonElement>>(emptyMap())"
        ));
        assert!(content.contains(
            "val traitContent: StateFlow<Map<String, JsonElement>> = _traitContent.asStateFlow()"
        ));
    }

    /// The splice function is the `@trait.X`[.slot] token contract: prefix
    /// `@trait.` then the name up to the next `.`, an unresolved children-array
    /// ref dropped, an unresolved prop ref nulled, cycle-guarded.
    #[test]
    fn view_model_defines_splice_content_with_trait_token_contract() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains("fun traitRefName(s: String): String?"));
        assert!(content.contains(r#"if (!s.startsWith("@trait."))"#));
        assert!(content.contains("fun spliceContent("));
        assert!(content.contains("fun spliceChildren("));
        assert!(content.contains("fun spliceProp("));
        assert!(
            content.contains("if (ref in seen)"),
            "cycle guard must be present"
        );
    }

    /// Live-push items are fed through the kernel exactly like a local
    /// dispatch (one fold path), and a broadcast this SAME client
    /// originated is ignored — never re-applied to its own origin.
    #[test]
    fn live_push_subscriber_feeds_kernel_and_ignores_own_client_id() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains("api.openLivePush { item -> onLivePushItem(item) }"));
        assert!(content.contains("private fun onLivePushItem(item: LiveBroadcastItem) {"));
        assert!(content.contains("if (item.originClientId == clientId) return"));
        assert!(content.contains("k.dispatch(trait, null, item.event, payloadJson)"));
        assert!(content.contains("foldResponse(result.response)"));
    }

    /// The theme comes from the kernel's own snapshot (`OrbitalKernel
    /// .snapshot().theme`), not a device dark-mode query — `themeTokens`/
    /// `themeMode` are Compose-observable `var`s seeded from the baked
    /// fallback until that snapshot lands.
    #[test]
    fn theme_comes_from_kernel_snapshot() {
        let module = OirModule::new("TestApp", "1.0.0");
        let content = generate_view_model_file(&module).content;
        assert!(content.contains(
            "var themeTokens: ThemeTokensJson by mutableStateOf(ThemeTokensJson.fallback)"
        ));
        assert!(content.contains("var themeMode: ColorMode by mutableStateOf(ColorMode.Light)"));
        assert!(content.contains("created.snapshot()"));
        assert!(content.contains("snap.theme?.let { applyResolvedTheme(it) }"));
        assert!(content.contains("themeTokens = theme.tokens"));
        assert!(content.contains(
            r#"themeMode = if (theme.mode == "dark") ColorMode.Dark else ColorMode.Light"#
        ));
        assert!(!content.contains("isSystemInDarkTheme"));
    }

    #[test]
    fn test_app_generates_navigation() {
        let backend = AndroidBackend::new();
        let mut module = OirModule::new("TestApp", "1.0.0");
        let mut page = OirPage::new("Home", "/");
        page.traits.push(OirTraitBinding::new("HomeLifecycle"));
        module.pages.push(page);

        let output = backend.generate(&module);
        let paths: Vec<_> = output.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"OrbitalViewModel.kt"));
        assert!(paths.contains(&"EffectHandlers.kt"));

        let app = output.files.iter().find(|f| f.path == "App.kt").unwrap();
        assert!(app.content.contains("NavHost"));
        assert!(app.content.contains("composable(\"/\")"));
        assert!(app.content.contains("GeneratedPage"));
        assert!(app
            .content
            .contains("AlmadarTheme(tokens = viewModel.themeTokens, mode ="));
        assert!(!app.content.contains("MaterialTheme {"));
    }

    /// `initAllTraits` fires once, at `GeneratedApp` mount — not per page —
    /// and the debug `Text("State: …")` scaffolding line is gone (real
    /// content now renders in its place).
    #[test]
    fn app_calls_init_all_traits_once_and_drops_debug_state_line() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let app = output.files.iter().find(|f| f.path == "App.kt").unwrap();
        assert_eq!(
            app.content.matches("viewModel.initAllTraits()").count(),
            1,
            "initAllTraits must be called exactly once"
        );
        assert!(
            !app.content.contains("Text(\"State: "),
            "the debug state line must be removed from GeneratedPage/PageBody"
        );
    }

    /// The page body and every overlay slot resolve `@trait.X` composition via
    /// `spliceContent` before reaching `SlotContent`/`CorePatternRegistry` — a
    /// raw `traitContent[traitName]`/slot value must never reach the registry.
    #[test]
    fn app_splices_main_and_overlay_content_before_rendering() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let app = output.files.iter().find(|f| f.path == "App.kt").unwrap();
        assert!(app
            .content
            .contains("val traitContentMap by viewModel.contentWithAwaiting.collectAsState()"));
        assert!(app.content.contains(
            "traitContentMap[name]?.let { name to spliceContent(it, traitContentMap, name) }"
        ));
        // Every classified overlay slot is spliced too (not just main).
        assert!(app
            .content
            .contains("?.let { it.key to spliceContent(it.value, traitContentMap, traitName) }"));
        assert!(app
            .content
            .contains(".map { it.key to spliceContent(it.value, traitContentMap, traitName) }"));
    }

    /// `SlotContent`'s `onEvent` reads the `eventEnvelope` every renderer body
    /// passes as its payload (`sourceTrait`/`actionPayload`) — the native
    /// mirror of `helpers.rs::queue_event`'s per-subtree source.
    #[test]
    fn app_slot_content_routes_events_by_envelope_source_trait() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let app = output.files.iter().find(|f| f.path == "App.kt").unwrap();
        assert!(app.content.contains("obj?.get(\"sourceTrait\")"));
        assert!(app.content.contains("obj?.get(\"actionPayload\")"));
        assert!(app
            .content
            .contains("viewModel.sendEvent(source, event, payload = payload)"));
    }

    /// `SlotContent.onEvent` resolves a control's dispatch trait straight
    /// from the clicked node itself (`sourceTrait`/`traitName` fallback) —
    /// there is no separate routing-by-`sourceTrait` lookup table to delete
    /// on Android (unlike the iOS twin's per-page dispatch table); this
    /// pins that absence so a future edit can't reintroduce one.
    #[test]
    fn app_no_longer_routes_by_source_trait() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let app = output.files.iter().find(|f| f.path == "App.kt").unwrap();
        assert!(!app.content.contains("routeTable"));
        assert!(!app.content.contains("sourceTraitTable"));
        // Exactly one dispatch call site in App.kt — the SlotContent onEvent
        // closure — no page-level indirection routing to it.
        assert_eq!(app.content.matches("viewModel.sendEvent(").count(), 1);
    }

    #[test]
    fn test_service_config_generation() {
        let mut headers = orbital_core_base::collections::IndexMap::new();
        headers.insert("Authorization".to_string(), "Bearer token".to_string());

        let service_ref = ServiceRef::Inline(ServiceDefinition::Rest(RestServiceDefInner {
            name: "backend".to_string(),
            description: Some("Backend API".to_string()),
            base_url: "https://api.example.com".to_string(),
            headers: Some(headers),
            auth: None,
            timeout: Some(5000),
        }));

        let content = generate_services_file(&[service_ref]).content;
        assert!(content.contains("data class BackendRestConfig"));
        assert!(content.contains("val baseUrl: String = \"https://api.example.com\""));
        assert!(content.contains("\"Authorization\" to \"Bearer token\""));
    }

    #[test]
    fn test_reference_field_type() {
        // A declared relation field stores the referenced row's id, not the
        // entity's shape — the core `TargetTypeRenderer::reference` default
        // (`self.string(None)`) applies now that the Kotlin backend no
        // longer overrides it to the entity's own class name.
        let mut entity = OirEntity::new("Order");
        entity.fields.push(OirField::new(
            "customer",
            OirType::Reference {
                entity: "Customer".to_string(),
            },
        ));
        entity.fields.push(OirField::optional(
            "backupCustomer",
            OirType::Reference {
                entity: "Customer".to_string(),
            },
        ));

        let content = generate_entity(&entity);
        assert!(content.contains("val customer: String"));
        assert!(content.contains("val backupCustomer: String? = null"));
        assert!(
            !content.contains("val backupCustomer: String?? = null"),
            "an optional reference must render exactly one `?`"
        );
    }

    #[test]
    fn an_entity_named_like_a_kotlin_type_is_declared_and_referenced_under_one_renamed_class() {
        let mut result = OirEntity::new("Result");
        let mut kind = OirField::new("kind", OirType::String);
        kind.enum_values = Some(vec!["ok".to_string()]);
        result.fields.push(kind);
        let content = generate_entity(&result);
        assert!(content.contains("class ResultEntity("), "{content}");
        assert!(content.contains("enum class ResultEntityKind"), "{content}");
        let mut run = OirEntity::new("Run");
        run.fields.push(OirField::new(
            "results",
            OirType::array(OirType::row("Result")),
        ));
        assert!(
            generate_entity(&run).contains("List<ResultEntity>"),
            "{}",
            generate_entity(&run)
        );
    }

    #[test]
    fn control_an_entity_name_no_kotlin_type_uses_keeps_its_name() {
        let content = generate_entity(&OirEntity::new("Note"));
        assert!(content.contains("class Note("), "{content}");
        assert!(!content.contains("NoteEntity"), "{content}");
    }

    #[test]
    fn a_row_field_is_the_entity_class_where_a_reference_field_is_an_id() {
        let mut entity = OirEntity::new("Note");
        entity.fields.push(OirField::new(
            "revisions",
            OirType::array(OirType::row("NoteRevision")),
        ));
        entity.fields.push(OirField::new(
            "tagIds",
            OirType::array(OirType::reference("NoteTag")),
        ));
        let content = generate_entity(&entity);
        assert!(
            content.contains("val revisions: List<NoteRevision>"),
            "{content}"
        );
        assert!(content.contains("val tagIds: List<String>"), "{content}");
        assert_eq!(
            classify_oir_type(&OirType::row("NoteRevision")),
            TypeMappingClass::Faithful
        );
    }

    #[test]
    fn enum_default_renders_the_declared_entry_name() {
        let mut entity = OirEntity::new("Task");
        let mut f = OirField::new("priority", OirType::String);
        f.enum_values = Some(vec!["low".to_string(), "high".to_string()]);
        f.default = Some(OirValue::String("high".to_string()));
        entity.fields.push(f);

        let content = generate_entity(&entity);
        assert!(content.contains("val priority: TaskPriority = TaskPriority.High"));
    }

    #[test]
    fn integer_default_is_a_long_literal_and_number_stays_double() {
        let mut entity = OirEntity::new("Product");
        let mut f = OirField::new("stock", OirType::Integer);
        f.default = Some(OirValue::Number(5.0));
        entity.fields.push(f);
        let content = generate_entity(&entity);
        assert!(content.contains("val stock: Long = 5L"));
        assert_eq!(kt_ty(&OirType::Number), "Double");
        assert_eq!(
            classify_oir_type(&OirType::Integer),
            TypeMappingClass::Faithful
        );
        assert_eq!(
            classify_oir_type(&OirType::Number),
            TypeMappingClass::Widening
        );
    }

    #[test]
    fn number_default_always_carries_a_decimal_point() {
        let mut entity = OirEntity::new("Product");
        let mut f = OirField::new("price", OirType::Number);
        f.default = Some(OirValue::Number(1.0));
        entity.fields.push(f);

        let content = generate_entity(&entity);
        assert!(content.contains("val price: Double = 1.0"));
    }

    #[test]
    fn nested_struct_optional_child_renders_exactly_one_question_mark() {
        // `nick_name`: `required: false` flag only, no `Optional` wrapper.
        // `note`: `OirField::optional` — both the flag AND the `Optional`
        // wrapper. Before the `effective_type` fix, the wrapper's own `?`
        // (from `render_type`'s `Optional` handling) combined with
        // `struct_ty`'s own `required`-based `?` into `String??`.
        let mut nick_name = OirField::new("nick_name", OirType::String);
        nick_name.required = false;
        let note = OirField::optional("note", OirType::String);
        let struct_ty = OirType::Struct {
            additional: None,
            fields: vec![OirField::new("full_name", OirType::String), nick_name, note].into(),
        };

        let (_, hoisted) = oir_type_to_kotlin_hoisted(&struct_ty, "Ctx");
        let decl = &hoisted[0];
        assert!(decl.contains("val nickName: String?"));
        assert!(decl.contains("val note: String?"));
        assert!(
            !decl.contains("??"),
            "optional struct field must never double up: {decl}"
        );
    }

    #[test]
    fn literal_type_mismatch_emits_a_marker_instead_of_panicking() {
        // A relation field defaulting to an object — the exact shape std
        // organisms currently declare for `seedRow : <Entity> = {}` (a `.lolo`
        // fix, not a codegen fix; see the task's own note). `Reference` isn't
        // an object-shaped arm in `render_default`, so this is a genuine
        // `LiteralMismatch`.
        let mut entity = OirEntity::new("Note");
        let mut f = OirField::new(
            "seedRow",
            OirType::Reference {
                entity: "Note".to_string(),
            },
        );
        let mut fields = orbital_core_base::ir::OirObject::new();
        fields.insert("x".to_string(), OirValue::Number(1.0));
        f.default = Some(OirValue::Object(fields));
        entity.fields.push(f);

        let content = generate_entity(&entity);
        assert!(content.contains(orbital_core_base::ir::LITERAL_TYPE_MISMATCH_MARKER));
        assert!(content.contains("expected reference(Note) got object"));
    }

    /// Characterization matrix for the `OirType → Kotlin` walk (now the shared
    /// `orbital_core::render_type` + `KotlinRenderer`). Leaf and container
    /// arms are pinned byte-for-byte; the `Struct`/`Union` arms pin the
    /// Phase-2 named-declaration output — the field references the type by
    /// bare name and the declaration hoists (see
    /// `oir_type_to_kotlin_hoisted`).
    fn kt_ty(ty: &OirType) -> String {
        oir_type_to_kotlin(ty, "Ctx")
    }

    #[test]
    fn char_map_type_to_kotlin_arms() {
        assert_eq!(kt_ty(&OirType::String), "String");
        assert_eq!(kt_ty(&OirType::Number), "Double");
        assert_eq!(kt_ty(&OirType::Integer), "Long");
        assert_eq!(kt_ty(&OirType::Boolean), "Boolean");
        assert_eq!(kt_ty(&OirType::Date), "String");
        assert_eq!(kt_ty(&OirType::DateTime), "String");
        assert_eq!(
            kt_ty(&OirType::SExpr),
            "kotlinx.serialization.json.JsonElement"
        );
        // A declared relation field stores the referenced row's id — the
        // core `reference` default (`self.string(None)`) applies since the
        // Kotlin backend no longer overrides it to the entity's class name.
        assert_eq!(kt_ty(&OirType::reference("Customer")), "String");
        assert_eq!(kt_ty(&OirType::enum_type("task_status")), "TaskStatus");
        assert_eq!(kt_ty(&OirType::Trait), "String");

        // Recursive arms.
        assert_eq!(kt_ty(&OirType::array(OirType::Number)), "List<Double>");
        assert_eq!(
            kt_ty(&OirType::map(OirType::String, OirType::Number)),
            "Map<String, Double>"
        );
        assert_eq!(kt_ty(&OirType::optional(OirType::Boolean)), "Boolean?");
        assert_eq!(
            kt_ty(&OirType::optional(OirType::optional(OirType::Integer))),
            "Long?"
        );

        // Struct: one required + one optional field. The field position now
        // carries the bare name and the `@Serializable data class` declaration
        // hoists (Phase-2 fix — the old arm spliced a declaration into type
        // position, which is not Kotlin). Optional here means
        // `required: false` on a bare `field_type` (NOT wrapped in
        // `OirType::Optional`) — matching how `type_for_field` hands fields to
        // this mapper.
        let mut nick_name = OirField::new("nick_name", OirType::String);
        nick_name.required = false;
        let struct_ty = OirType::Struct {
            additional: None,
            fields: vec![OirField::new("full_name", OirType::String), nick_name].into(),
        };
        let (ty, hoisted) = oir_type_to_kotlin_hoisted(&struct_ty, "Ctx");
        assert_eq!(ty, "Ctx");
        assert_eq!(
            hoisted,
            vec!["@Serializable\ndata class Ctx(val fullName: String, val nickName: String?)"]
        );

        // Nested structs extend the positional name — no shared-context
        // same-name collision.
        let nested = OirType::Struct {
            additional: None,
            fields: vec![
                OirField::new("geo", struct_ty.clone()),
                OirField::new("alt", struct_ty),
            ]
            .into(),
        };
        let (ty, hoisted) = oir_type_to_kotlin_hoisted(&nested, "Ctx");
        assert_eq!(ty, "Ctx");
        assert_eq!(
            hoisted,
            vec![
                "@Serializable\ndata class CtxGeo(val fullName: String, val nickName: String?)",
                "@Serializable\ndata class CtxAlt(val fullName: String, val nickName: String?)",
                "@Serializable\ndata class Ctx(val geo: CtxGeo, val alt: CtxAlt)",
            ]
        );

        // Union: a named sealed class whose subtypes are @Serializable
        // @SerialName-tagged data classes; nested variant shapes hoist under
        // `{Name}{Variant}…`.
        let union_ty = OirType::Union {
            variants: vec![
                OirField::new(
                    "book",
                    OirType::Struct {
                        additional: None,
                        fields: vec![OirField::new("kind", OirType::String)].into(),
                    },
                ),
                OirField::new(
                    "movie",
                    OirType::Struct {
                        additional: None,
                        fields: vec![OirField::new("kind", OirType::String)].into(),
                    },
                ),
            ]
            .into(),
        };
        let (ty, hoisted) = oir_type_to_kotlin_hoisted(&union_ty, "Ctx");
        assert_eq!(ty, "Ctx");
        assert_eq!(
            hoisted,
            vec![
                "@Serializable(with = CtxSerializer::class)\nsealed class Ctx {\n    @Serializable\n    data class CtxBook(val kind: String) : Ctx()\n    @Serializable\n    data class CtxMovie(val kind: String) : Ctx()\n}\n\nobject CtxSerializer : kotlinx.serialization.KSerializer<Ctx> {\n    override val descriptor: kotlinx.serialization.descriptors.SerialDescriptor = kotlinx.serialization.json.JsonElement.serializer().descriptor\n\n    override fun deserialize(decoder: kotlinx.serialization.encoding.Decoder): Ctx {\n        val input = decoder as kotlinx.serialization.json.JsonDecoder\n        val json = input.json\n        val element = input.decodeJsonElement()\n        try { return json.decodeFromJsonElement(kotlinx.serialization.serializer<Ctx.CtxBook>(), element) } catch (e: kotlinx.serialization.SerializationException) {} catch (e: IllegalArgumentException) {}\n        try { return json.decodeFromJsonElement(kotlinx.serialization.serializer<Ctx.CtxMovie>(), element) } catch (e: kotlinx.serialization.SerializationException) {} catch (e: IllegalArgumentException) {}\n        throw kotlinx.serialization.SerializationException(\"no Ctx arm matches\")\n    }\n\n    override fun serialize(encoder: kotlinx.serialization.encoding.Encoder, value: Ctx) {\n        val output = encoder as kotlinx.serialization.json.JsonEncoder\n        val json = output.json\n        output.encodeJsonElement(when (value) {\n            is Ctx.CtxBook -> json.encodeToJsonElement(kotlinx.serialization.serializer<Ctx.CtxBook>(), value)\n            is Ctx.CtxMovie -> json.encodeToJsonElement(kotlinx.serialization.serializer<Ctx.CtxMovie>(), value)\n        })\n    }\n}"
            ]
        );
    }

    #[test]
    fn a_default_on_an_aliased_union_field_constructs_the_arm_under_the_alias() {
        let mut named = std::collections::BTreeMap::new();
        named.insert(
            "Host".to_string(),
            OirType::Union {
                variants: vec![
                    OirField::new("string", OirType::String),
                    OirField::new(
                        "Env",
                        OirType::Struct { additional: None, fields: vec![OirField::new("anchor", OirType::String)].into() },
                    ),
                ]
                .into(),
            },
        );
        let mut entity = OirEntity::new("Holder");
        let mut host = OirField::new("host", OirType::TypeRef { name: "Host".to_string() });
        host.required = false;
        host.default = Some(OirValue::String("api.example.test".to_string()));
        entity.fields.push(host);
        let content = generate_entity_in(&entity, &HoistedTypeNames::default(), &named);
        assert!(!content.contains("LITERAL_TYPE_MISMATCH"), "{content}");
        assert!(content.contains("Host.HostString(\"api.example.test\")"), "{content}");
        entity.fields[0].default = Some(OirValue::Number(1.0));
        assert!(
            generate_entity_in(&entity, &HoistedTypeNames::default(), &named).contains("LITERAL_TYPE_MISMATCH"),
            "control: a number fits no arm"
        );
    }

    #[test]
    fn a_union_decodes_a_bare_primitive_arm_and_constructs_its_default() {
        let env = OirType::Struct {
            additional: None,
            fields: vec![OirField::new("anchor", OirType::String)].into(),
        };
        let union_ty = OirType::Union {
            variants: vec![
                OirField::new("string", OirType::String),
                OirField::new("Env", env),
            ]
            .into(),
        };
        let (ty, hoisted) = oir_type_to_kotlin_hoisted(&union_ty, "HolderHost");
        assert_eq!(ty, "HolderHost");
        assert_eq!(hoisted, vec!["@Serializable(with = HolderHostSerializer::class)\nsealed class HolderHost {\n    data class HolderHostString(val value: String) : HolderHost()\n    @Serializable\n    data class HolderHostEnv(val anchor: String) : HolderHost()\n}\n\nobject HolderHostSerializer : kotlinx.serialization.KSerializer<HolderHost> {\n    override val descriptor: kotlinx.serialization.descriptors.SerialDescriptor = kotlinx.serialization.json.JsonElement.serializer().descriptor\n\n    override fun deserialize(decoder: kotlinx.serialization.encoding.Decoder): HolderHost {\n        val input = decoder as kotlinx.serialization.json.JsonDecoder\n        val json = input.json\n        val element = input.decodeJsonElement()\n        try { return HolderHost.HolderHostString(json.decodeFromJsonElement(kotlinx.serialization.serializer<String>(), element)) } catch (e: kotlinx.serialization.SerializationException) {} catch (e: IllegalArgumentException) {}\n        try { return json.decodeFromJsonElement(kotlinx.serialization.serializer<HolderHost.HolderHostEnv>(), element) } catch (e: kotlinx.serialization.SerializationException) {} catch (e: IllegalArgumentException) {}\n        throw kotlinx.serialization.SerializationException(\"no HolderHost arm matches\")\n    }\n\n    override fun serialize(encoder: kotlinx.serialization.encoding.Encoder, value: HolderHost) {\n        val output = encoder as kotlinx.serialization.json.JsonEncoder\n        val json = output.json\n        output.encodeJsonElement(when (value) {\n            is HolderHost.HolderHostString -> json.encodeToJsonElement(kotlinx.serialization.serializer<String>(), value.value)\n            is HolderHost.HolderHostEnv -> json.encodeToJsonElement(kotlinx.serialization.serializer<HolderHost.HolderHostEnv>(), value)\n        })\n    }\n}"]);
        let default = render_default(
            &KotlinLiteral {
                union_name: "HolderHost",
            },
            &orbital_core_base::ir::OirValue::String("api.example.test".into()),
            &union_ty,
            None,
        );
        assert_eq!(
            default,
            Ok(Some(
                "HolderHost.HolderHostString(\"api.example.test\")".to_string()
            ))
        );
    }

    // -----------------------------------------------------------------------
    // Parity gate: emitted Kotlin slotRole arms match orbital_core::slot_role
    // for every canonical slot name.
    // -----------------------------------------------------------------------

    #[test]
    fn slot_role_kotlin_parity_with_orbital_core() {
        let kt = generate_slot_role_file().content;

        // Each entry is (slot_name, expected_core_role, per_name_kt_arm_substring).
        // The arm substring must appear verbatim in the emitted SlotRole.kt `when` block
        // and contains BOTH the exact name literal AND the role — so corrupting any single
        // name (e.g. "modal" → "moodal") or its role (SlotRole.Modal → SlotRole.Main)
        // fails this entry's assertion independently of every other entry.
        let cases: &[(&str, CoreSlotRole, &str)] = &[
            // main-group: three names share one arm; each needle covers name+role.
            (
                "main",
                CoreSlotRole::Main,
                "name == \"main\" || name == \"content\" || name == \"screen\" -> SlotRole.Main",
            ),
            (
                "content",
                CoreSlotRole::Main,
                "name == \"content\" || name == \"screen\" -> SlotRole.Main",
            ),
            (
                "screen",
                CoreSlotRole::Main,
                "name == \"screen\" -> SlotRole.Main",
            ),
            // single-name arms
            (
                "sidebar",
                CoreSlotRole::Sidebar,
                "name == \"sidebar\" -> SlotRole.Sidebar",
            ),
            (
                "drawer",
                CoreSlotRole::Drawer,
                "name == \"drawer\" || name == \"dock\" -> SlotRole.Drawer",
            ),
            (
                "dock",
                CoreSlotRole::Drawer,
                "name == \"dock\" -> SlotRole.Drawer",
            ),
            // modal-group: two names share one arm
            (
                "modal",
                CoreSlotRole::Modal,
                "name == \"modal\" || name == \"center\" -> SlotRole.Modal",
            ),
            (
                "center",
                CoreSlotRole::Modal,
                "name == \"center\" -> SlotRole.Modal",
            ),
            // overlay exact-match arm (distinct from the prefix arm)
            (
                "overlay",
                CoreSlotRole::Overlay,
                "name == \"overlay\" -> SlotRole.Overlay",
            ),
            // overlay prefix arm
            (
                "overlay.dialogue",
                CoreSlotRole::Overlay,
                "name.startsWith(\"overlay.\") -> SlotRole.Overlay",
            ),
            (
                "toast",
                CoreSlotRole::Toast,
                "name == \"toast\" -> SlotRole.Toast",
            ),
            // hud-group: hud and hud-top share one arm
            (
                "hud",
                CoreSlotRole::HudTop,
                "name == \"hud\" || name == \"hud-top\" -> SlotRole.HudTop",
            ),
            (
                "hud-top",
                CoreSlotRole::HudTop,
                "name == \"hud-top\" -> SlotRole.HudTop",
            ),
            // hud prefix arm
            (
                "hud.health",
                CoreSlotRole::HudTop,
                "name.startsWith(\"hud.\") -> SlotRole.HudTop",
            ),
            (
                "hud-bottom",
                CoreSlotRole::HudBottom,
                "name == \"hud-bottom\" -> SlotRole.HudBottom",
            ),
            (
                "floating",
                CoreSlotRole::Floating,
                "name == \"floating\" -> SlotRole.Floating",
            ),
            (
                "system",
                CoreSlotRole::System,
                "name == \"system\" -> SlotRole.System",
            ),
        ];

        for (name, expected_core_role, arm_needle) in cases {
            // Confirm orbital_core canonical owner agrees.
            assert_eq!(
                core_slot_role(name),
                *expected_core_role,
                "orbital_core::slot_role({:?}) mismatch",
                name
            );

            // Confirm the emitted Kotlin `when` arm contains BOTH the exact name literal
            // AND the correct SlotRole variant.  A per-name needle ensures that changing
            // "modal" -> SlotRole.Main (while "center" -> SlotRole.Modal still exists)
            // would fail *this* entry — the test is non-vacuous per slot name.
            assert!(
                kt.contains(arm_needle),
                "SlotRole.kt missing exact arm for slot {:?}; expected substring:\n  {}\ngot:\n{}",
                name,
                arm_needle,
                kt
            );
        }
    }

    #[test]
    fn slot_role_file_emitted_in_generate_output() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let paths: Vec<&str> = output.files.iter().map(|f| f.path.as_str()).collect();
        assert!(
            paths.contains(&"SlotRole.kt"),
            "generate() must emit SlotRole.kt; got: {:?}",
            paths
        );
    }

    #[test]
    fn app_file_imports_slot_role_and_dispatches_overlays() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let app = output.files.iter().find(|f| f.path == "App.kt").unwrap();

        // Root composable uses slotRole for dispatch.
        assert!(
            app.content.contains("slotRole("),
            "App.kt must call slotRole() to dispatch slot roles"
        );
        assert!(
            app.content.contains("SlotRole.Modal"),
            "App.kt must handle Modal slots"
        );
        assert!(
            app.content.contains("SlotRole.Drawer"),
            "App.kt must handle Drawer slots"
        );
        assert!(
            app.content.contains("SlotRole.Overlay"),
            "App.kt must handle Overlay slots"
        );
        assert!(
            app.content.contains("SlotRole.Toast"),
            "App.kt must handle Toast slots"
        );
        assert!(
            app.content.contains("SlotRole.HudTop"),
            "App.kt must handle HudTop slots"
        );
        assert!(
            app.content.contains("SlotRole.HudBottom"),
            "App.kt must handle HudBottom slots"
        );
        assert!(
            app.content.contains("SlotRole.Sidebar"),
            "App.kt must handle Sidebar slots"
        );
        assert!(
            app.content.contains("SlotRole.Floating"),
            "App.kt must handle Floating slots"
        );
        // Dialog is the Compose widget for Modal slots.
        assert!(
            app.content.contains("Dialog("),
            "App.kt must use Dialog for Modal slots"
        );
        // ModalNavigationDrawer is the ONLY widget for Drawer slots — it used to
        // be duplicated with a ModalBottomSheet rendering the same drawerContent
        // a second time; that duplicate is removed (C0, §157).
        assert!(
            app.content.contains("ModalNavigationDrawer("),
            "App.kt must use ModalNavigationDrawer for Drawer slots"
        );
        assert!(
            !app.content.contains("ModalBottomSheet("),
            "App.kt must not duplicate the Drawer slot as a ModalBottomSheet"
        );
        // The debug "Page: <name>" placeholder never reaches a real screen.
        assert!(
            !app.content.contains("Text(\"Page: "),
            "App.kt must not render a debug page-name Text"
        );
    }

    #[test]
    fn effect_handler_clears_slot_on_null_content() {
        let content = generate_effect_handlers_file().content;
        // Null content must remove the slot from the map (close the overlay).
        assert!(
            content.contains("uiSlots.value = uiSlots.value - slot"),
            "EffectHandlers must remove slot from map when content is null/JsonNull"
        );
        assert!(
            content.contains("JsonNull"),
            "EffectHandlers must import/check JsonNull to detect null slot content"
        );
    }

    /// Coverage gate: the EffectHandlers `when` must handle every client-effect kind the kernel
    /// can hand back (orbital_core::effects::CLIENT_EFFECT_KINDS) — no silent fall-through.
    #[test]
    fn effect_handlers_cover_all_client_effect_kinds() {
        let content = generate_effect_handlers_file().content;
        for kind in orbital_core_base::effect_types::CLIENT_EFFECT_KINDS {
            let arm = format!("\"{kind}\" ->");
            assert!(
                content.contains(&arm),
                "EffectHandlers.kt missing an arm for client effect `{kind}` (expected `{arm}`)"
            );
        }
    }

    /// Regression: `EffectHandlers.kt` called `.contentOrNull` without importing
    /// `kotlinx.serialization.json.contentOrNull` — a structural-assertion-only
    /// test suite never catches an unresolved-reference compile error, only a
    /// real `./gradlew assembleDebug` does (which is exactly what caught this).
    /// Every generated file that USES a `kotlinx.serialization.json` extension
    /// (`.jsonPrimitive`/`.jsonArray`/`.jsonObject`/`.contentOrNull`) must import it.
    #[test]
    fn generated_files_import_every_json_extension_they_use() {
        let backend = AndroidBackend::new();
        let module = OirModule::new("TestApp", "1.0.0");
        let output = backend.generate(&module);
        let authored = [
            "ApiClient.kt",
            "EffectHandlers.kt",
            "OrbitalViewModel.kt",
            "App.kt",
        ];
        let extensions = ["contentOrNull", "jsonPrimitive", "jsonArray"];
        for path in authored {
            let file = output.files.iter().find(|f| f.path == path).unwrap();
            for ext in extensions {
                if file.content.contains(&format!(".{ext}")) {
                    let import = format!("import kotlinx.serialization.json.{ext}");
                    assert!(
                        file.content.contains(&import),
                        "{path} uses `.{ext}` without `{import}`"
                    );
                }
            }
        }
    }

    #[test]
    fn view_model_tracks_live_main_writers_in_first_write_order() {
        let view_model = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(view_model
            .contains("private val _mainOrder = MutableStateFlow<List<String>>(emptyList())"));
        assert!(
            view_model.contains("private val _lastMainWriter = MutableStateFlow<String?>(null)")
        );
        assert!(view_model
            .contains("EffectHandlers(_uiSlots, _traitContent, _mainOrder, _lastMainWriter,"));
        let vm = generate_effect_handlers_file().content;
        let append =
            "if (sourceTrait !in mainOrder.value) mainOrder.value = mainOrder.value + sourceTrait";
        let remove = "mainOrder.value = mainOrder.value - sourceTrait";
        assert!(
            vm.contains(append),
            "a new writer is appended; a re-render keeps its position"
        );
        assert!(vm.contains(remove), "a clear removes only that trait");
        assert!(vm.contains("lastMainWriter.value = sourceTrait"));
        assert!(vm.contains("if (lastMainWriter.value == sourceTrait) lastMainWriter.value = null"));
        let overlay = vm
            .find("uiSlots.value = uiSlots.value + (slot to content)")
            .unwrap();
        assert!(
            vm.find(append).unwrap() < overlay,
            "only the main branch marks a main owner"
        );
        // control: no previous-writer fallback and no wholesale reset of other writers
        assert!(!vm.contains("mainOrder.value = emptyList()"));
        assert!(!vm.contains("mainOrder.value = listOf("));
    }

    #[test]
    fn page_carries_every_bound_trait_and_stacks_live_writers() {
        let mut module = OirModule::new("TestApp", "1.0.0");
        let mut page = OirPage::new("Browse", "/threadposts");
        page.traits.push(OirTraitBinding::new("AuthorPresence"));
        page.traits.push(OirTraitBinding::new("ThreadPostBrowse"));
        module.pages.push(page);
        let app = generate_app_file(&module).content;
        assert!(app.contains(
            "GeneratedPage(\"Browse\", viewModel, listOf(\"AuthorPresence\", \"ThreadPostBrowse\"))"
        ));
        assert!(app.contains("val liveTraits = mainOrder.filter { it in traitNames }"));
        assert!(app.contains("1 -> SlotContent(mainContents[0].second"));
        assert!(app.contains("verticalArrangement = Arrangement.spacedBy(24.dp)"));
        assert!(app.contains("import androidx.compose.foundation.layout.Arrangement"));
        // control: a one-trait page keeps a one-element list; no first-trait-only binding
        let mut single = OirModule::new("TestApp", "1.0.0");
        let mut p = OirPage::new("Home", "/");
        p.traits.push(OirTraitBinding::new("HomeLifecycle"));
        single.pages.push(p);
        assert!(generate_app_file(&single)
            .content
            .contains("listOf(\"HomeLifecycle\"))"));
        assert!(!app.contains("traitContentMap[traitName]"));
    }

    #[test]
    fn page_active_trait_follows_the_most_recent_main_writer() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(app.contains(
            "val traitName = lastMainWriter?.takeIf { it in liveTraits } ?: liveTraits.lastOrNull() ?: traitNames.firstOrNull() ?: \"\""
        ));
    }

    #[test]
    fn root_exposes_test_tags_as_resource_ids() {
        let module = OirModule::new("TestApp", "1.0.0");
        let app = generate_app_file(&module).content;
        assert!(app.contains("semantics { testTagsAsResourceId = true }"));
        assert!(app.contains("import androidx.compose.ui.semantics.testTagsAsResourceId"));
        assert!(
            app.contains("@OptIn(ExperimentalComposeUiApi::class)\n@Composable\nfun GeneratedApp")
        );
    }

    /// Item 2 of G-ORB-COMPILER-038 stays open: the envelope copies the node's own
    /// `sourceTrait`, which only the splice stamps onto nested nodes.
    #[test]
    fn envelope_routing_still_depends_on_the_splice_stamp() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains(r#"if (hasType) out["sourceTrait"] = JsonPrimitive(own)"#));
        let app = generate_app_file(&module).content;
        assert!(
            app.contains(r#"obj?.get("sourceTrait")?.jsonPrimitive?.contentOrNull ?: traitName"#)
        );
    }

    #[test]
    fn api_base_url_override_is_a_debuggable_only_launch_extra() {
        let module = OirModule::new("TestApp", "1.0.0");
        let activity = generate_generated_activity_file(&module).content;
        let extra = activity
            .find(r#"intent.getStringExtra("ORBITAL_API_BASE_URL")"#)
            .expect("API base override extra missing");
        let gate = activity.find("if (debuggable").unwrap();
        let set_content = activity.find("setContent {").unwrap();
        assert!(gate < extra && extra < set_content);
        assert!(activity.contains("DebugLaunch.apiBaseUrl ="));
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains("var apiBaseUrl: String? = null"));
        assert!(vm.contains("OrbitalApi(DebugLaunch.apiBaseUrl ?: BASE_URL)"));
    }

    #[test]
    fn auth_token_extra_is_debuggable_only_and_reaches_the_api_client() {
        let module = OirModule::new("TestApp", "1.0.0");
        let activity = generate_generated_activity_file(&module).content;
        let extra = activity
            .find(r#"intent.getStringExtra("ORBITAL_AUTH_TOKEN")"#)
            .expect("auth token extra missing");
        let gate = activity.find("if (debuggable").unwrap();
        let set_content = activity.find("setContent {").unwrap();
        assert!(gate < extra && extra < set_content);
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains("@Volatile var authToken: String? = null"));
        assert!(vm.contains("DebugLaunch.authToken?.let { client.authToken = it }"));
        let api = generate_api_client_file(&module).content;
        assert!(api.contains(
            r#"authToken?.let { requestBuilder.header("Authorization", "Bearer $it") }"#
        ));
        assert!(api.contains(r#"authToken?.let { header("Authorization", "Bearer $it") }"#));
    }

    #[test]
    fn auth_token_extra_control_nothing_else_assigns_the_token() {
        let module = OirModule::new("TestApp", "1.0.0");
        let activity = generate_generated_activity_file(&module).content;
        assert_eq!(activity.matches("ORBITAL_AUTH_TOKEN").count(), 2);
        let vm = generate_view_model_file(&module).content;
        assert_eq!(vm.matches("client.authToken =").count(), 1);
        assert!(!vm.contains("ORBITAL_AUTH_TOKEN"));
    }

    #[test]
    fn native_sign_in_adopts_the_stored_session_before_the_live_push_and_the_first_init() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        let adopt = vm
            .find("            adoptStoredSession()")
            .expect("session never adopted");
        let live = vm.find("            openLivePush()").unwrap();
        let ready = vm.find("kernelReady.complete(Unit)").unwrap();
        assert!(
            adopt < live && live < ready,
            "signed requests need the session first"
        );
        assert!(vm.contains("KeystoreSessionStore(application)"));
        assert!(vm.contains("OrbitalSessionBinding({ api.authToken = it })"));
        assert!(vm.contains(r#"const val HOST_SIGN_IN_ROUTE = "/login""#));
    }

    #[test]
    fn native_sign_in_identity_change_reconnects_live_push_and_reinits_only_after_ready() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        let apply = vm.find("private fun applySession").unwrap();
        let body = &vm[apply..];
        assert!(body.contains("if (!identityChanged || !isReady) return"));
        assert!(body.find("openLivePush()").unwrap() < body.find("initAllTraits()").unwrap());
    }

    #[test]
    fn native_sign_in_control_the_persona_token_keeps_the_stored_session_out() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        let adopt = vm.find("private fun adoptStoredSession()").unwrap();
        assert!(vm[adopt..].contains(
            "if (DebugLaunch.authToken == null) {\n            auth.loadStoredSession()"
        ));
    }

    #[test]
    fn native_sign_in_reads_the_auth_declaration_of_the_build_declared_app_origin() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        let auth = vm.find("    val auth = OrbitalAuth(").expect("auth missing");
        let end = auth + vm[auth..].find("\n    )\n").unwrap();
        assert!(vm[auth..end].contains("appOrigin = orbitalAppOrigin(application),"));
        assert!(
            vm[auth..end].contains("orbitalAuthConfig(application, DebugLaunch.authEmulatorHost),"),
            "control: the Firebase config is still passed for a 404 declaration"
        );
    }

    #[test]
    fn native_sign_in_emulator_override_is_a_debuggable_only_extra() {
        let module = OirModule::new("TestApp", "1.0.0");
        let activity = generate_generated_activity_file(&module).content;
        let extra = activity
            .find(r#"intent.getStringExtra("ORBITAL_AUTH_EMULATOR_HOST")"#)
            .expect("extra missing");
        let gate = activity.find("if (debuggable").unwrap();
        let set_content = activity.find("setContent {").unwrap();
        assert!(gate < extra && extra < set_content);
        assert_eq!(
            activity
                .matches(r#"getStringExtra("ORBITAL_AUTH_EMULATOR_HOST")"#)
                .count(),
            1
        );
    }

    #[test]
    fn native_sign_in_live_push_is_cancellable_and_reads_the_current_token_per_connect() {
        let api = generate_api_client_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(api.contains(
            "fun openLivePush(onItem: (LiveBroadcastItem) -> Unit): LivePushSubscription"
        ));
        assert!(api.contains("if (subscription.cancelled) return@connect"));
        let connect = api.find("connect = connect@{").unwrap();
        assert!(
            api[connect..].contains("authToken?.let { requestBuilder.header("),
            "token must be read inside connect"
        );
    }

    #[test]
    fn native_sign_in_host_route_is_in_the_nav_host_and_pages_cannot_shadow_it() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(app.contains(
            "composable(OrbitalViewModel.HOST_SIGN_IN_ROUTE) { OrbitalSignInScreen(viewModel) }"
        ));
        assert!(app.contains("import generated.patterns.core.OrbitalSignInScreen"));
    }

    #[test]
    fn native_sign_in_token_refresh_rides_the_composition_lifecycle_not_the_activity() {
        let module = OirModule::new("TestApp", "1.0.0");
        let activity = generate_generated_activity_file(&module).content;
        assert!(!activity.contains("viewModels"), "touching the view model in the activity builds it before the first composition, which races the initial-route replacement");
        let app = generate_app_file(&module).content;
        assert!(app
            .contains("repeatOnLifecycle(Lifecycle.State.RESUMED) { viewModel.refreshSession() }"));
    }

    fn access_module(sign_in: Option<&str>) -> OirModule {
        let mut module = OirModule::new("TestApp", "1.0.0");
        let mut private = OirPage::new("Account", "/account");
        private.access = Some(orbital_core_base::schema::PageAccess::Authenticated);
        let mut public = OirPage::new("Home", "/home");
        public.access = Some(orbital_core_base::schema::PageAccess::Public);
        module.pages = vec![private, public, OirPage::new("About", "/about")];
        module.site = sign_in.map(|route| orbital_core_base::schema::SiteMeta {
            sign_in: Some(route.to_string()),
            ..Default::default()
        });
        module
    }

    #[test]
    fn page_access_an_authenticated_page_composes_through_the_boundary_with_the_declared_sign_in() {
        let app = generate_app_file(&access_module(Some("/login"))).content;
        assert!(app.contains(
            r#"composable("/account") { AuthenticatedPage("/account", "/login", viewModel, navController) { GeneratedPage("Account""#
        ));
        assert!(app.contains("private fun AuthenticatedPage("));
        assert!(app.contains("key(session?.uid) { content() }"));
        assert!(
            app.contains("navController.navigate(signIn) { popUpTo(path) { inclusive = true } }")
        );
    }

    fn gated_trait_module() -> OirModule {
        let mut module = access_module(Some("/login"));
        for name in ["AccountView", "HomeView"] {
            let mut t = orbital_core_base::ir::OirTrait::new(name);
            t.events.push(orbital_core_base::ir::OirEvent::new("INIT"));
            module.traits.push(t);
        }
        let bind = |name: &str| orbital_core_base::ir::OirTraitBinding {
            trait_name: name.to_string(),
            trait_id: None,
            config: None,
        };
        module.pages[0].traits = vec![bind("AccountView")];
        module.pages[1].traits = vec![bind("HomeView")];
        module
    }

    #[test]
    fn page_access_a_gated_only_trait_inits_when_its_page_mounts_for_a_viewer_not_at_app_start() {
        let module = gated_trait_module();
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains(r#"TRAITS_WITH_INIT: Set<String> = setOf("HomeView")"#));
        assert!(vm.contains(r#"GATED_PAGE_TRAITS: Map<String, List<String>> = mapOf("/account" to listOf("AccountView"))"#));
        assert!(vm.contains("fun mountGatedPage(path: String, viewer: String)"));
        assert!(vm.contains("kernel?.mount(pending)"));
        let app = generate_app_file(&module).content;
        assert!(
            app.contains("LaunchedEffect(path, viewer) { viewModel.mountGatedPage(path, viewer) }")
        );
    }

    #[test]
    fn page_access_control_an_ungated_app_inits_every_trait_at_start() {
        let mut module = gated_trait_module();
        module.pages[0].access = None;
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains(r#"TRAITS_WITH_INIT: Set<String> = setOf("AccountView", "HomeView")"#));
        assert!(vm.contains("GATED_PAGE_TRAITS: Map<String, List<String>> = emptyMap()"));
    }

    #[test]
    fn page_access_control_public_and_undeclared_pages_compose_directly() {
        let app = generate_app_file(&access_module(Some("/login"))).content;
        assert!(app.contains(r#"composable("/home") { GeneratedPage("Home""#));
        assert!(app.contains(r#"composable("/about") { GeneratedPage("About""#));
        let ungated = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(!ungated.contains("AuthenticatedPage"));
    }

    #[test]
    fn page_access_without_a_declared_sign_in_names_none_and_denial_navigates_nowhere() {
        let app = generate_app_file(&access_module(None)).content;
        assert!(app.contains(r#"AuthenticatedPage("/account", "", viewModel, navController)"#));
        assert!(app.contains("if (signIn.isNotEmpty()) navController.navigate(signIn)"));
    }

    #[test]
    fn page_access_viewer_is_authenticated_by_a_session_or_the_debug_persona_token() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(vm.contains("val hasLaunchToken: Boolean get() = DebugLaunch.authToken != null"));
        let app = generate_app_file(&access_module(None)).content;
        assert!(app.contains("if (session != null || viewModel.hasLaunchToken)"));
    }

    #[test]
    fn theme_mode_the_host_provides_the_toggle_through_a_composition_local_and_the_kernel() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(app.contains("LocalAlmadarThemeMode provides AlmadarThemeModeControl(viewModel.themeMode == ColorMode.Dark) { viewModel.toggleThemeMode() }, LocalAlmadarCanvasTheme provides viewModel.canvasTheme"));
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        let start = vm
            .find("fun toggleThemeMode()")
            .expect("toggleThemeMode missing");
        let toggle = &vm[start..start + vm[start..].find("A debuggable launch").unwrap()];
        assert!(toggle.contains(
            r#"live.setThemeMode(if (themeMode == ColorMode.Dark) "light" else "dark")"#
        ));
        assert!(toggle.contains("snap.theme?.let { applyResolvedTheme(it) }"));
        assert!(toggle.contains("canvasTheme = snap.canvasTheme"));
        assert!(
            toggle.contains("motion = snap.motion"),
            "the mode switch re-reads the resolved motion"
        );
        assert!(app.contains("LocalAlmadarResolvedMotion provides viewModel.motion"));
        assert!(app.contains(
            ".almadarSurfaceEnter(\"pageEnter\", AlmadarEnterTiming.Page, replayKey = pageName)"
        ));
        assert!(app.contains(
            "Modifier.fillMaxWidth().almadarSlotEnter(content, slotEnterKey(name, content))"
        ));
        assert!(app.contains(
            ".almadarSurfaceEnter(\"toastEnter\", AlmadarEnterTiming.Toast, replayKey = name)"
        ));
        assert!(
            !toggle.contains("sendEvent"),
            "the toggle is a local control, not a bus event"
        );
    }

    #[test]
    fn native_sign_in_files_and_tests_are_emitted_and_the_host_gates_nothing() {
        let out = AndroidBackend::new().generate(&OirModule::new("TestApp", "1.0.0"));
        let find = |path: &str| {
            out.files
                .iter()
                .find(|f| f.path == path)
                .unwrap_or_else(|| panic!("{path} not emitted"))
        };
        let auth = &find("patterns/core/bridge/OrbitalAuth.kt").content;
        let screen = &find("patterns/core/bridge/OrbitalSignIn.kt").content;
        assert!(
            auth.contains("accounts:signInWithPassword")
                && auth.contains("accounts:signInWithCustomToken")
        );
        assert!(screen.contains("KeyProperties.KEY_ALGORITHM_AES"));
        assert!(
            find("app/src/test/kotlin/generated/patterns/core/OrbitalAuthTest.kt")
                .content
                .contains("class OrbitalAuthTest")
        );
        for source in [auth, screen] {
            for forbidden in [
                "navController",
                "navigate(",
                "navigationEvents",
                "rootReplacements",
            ] {
                assert!(
                    !source.contains(forbidden),
                    "host auth code must not route from auth state: {forbidden}"
                );
            }
        }
    }

    #[test]
    fn api_base_url_override_control_baked_url_is_still_the_default() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains(r#"BASE_URL = "http://10.0.2.2:3030""#));
        assert!(!vm.contains("ORBITAL_NAME"));
    }

    /// A fold can owe the host legs of its own (a refetch after a persist's success): the view model posts and folds
    /// them in order, queued behind each other, and a failed owed leg is surfaced without restoring the confirmed leg.
    #[test]
    fn view_model_posts_the_follow_on_legs_a_fold_owes() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        let start = vm.find("private suspend fun postServerLegAndFold").unwrap();
        let end = vm[start..]
            .find("private suspend fun postOwedLegs")
            .unwrap();
        assert!(vm[start..start + end].contains("postOwedLegs(applied.serverLegs, requestTrait)"));
        let owed_start = vm.find("private suspend fun postOwedLegs").unwrap();
        let owed_end = vm[owed_start..]
            .find("private suspend fun resyncFrames")
            .unwrap();
        let owed = &vm[owed_start..owed_start + owed_end];
        assert!(owed.contains("queue.addAll(applied.serverLegs)"));
        assert!(owed.contains("queue.removeFirst()"));
        assert!(!owed.contains("restore("));
        let bridge = include_str!("../renderers/compose/renderers/bridge/OrbitalKernelBridge.kt");
        assert!(bridge.contains("typealias KernelAppliedResult = KernelAppliedWire"));
    }

    #[test]
    fn every_server_leg_failure_branch_restores() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        let start = vm.find("private suspend fun postServerLegAndFold").unwrap();
        let end = vm[start..].find("companion object").unwrap();
        let body = &vm[start..start + end];
        assert!(body.contains(
            ".onFailure { throwable ->\n                restore(throwable.message ?: throwable.toString())"
        ));
        assert!(body.contains("restore(message)"));
        assert!(
            body.contains("Result.success(kernelCalls.withLock { k.applyServerResponse(raw, alreadyDelivered) })"),
            "an apply the kernel refuses must be handled:\n{body}"
        );
        assert!(body.contains("restore(reason)"));
    }

    #[test]
    fn applied_server_response_folds_through_the_dispatch_fold() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains("foldResponse(result.response)"));
        assert!(vm.contains("foldResponse(applied.response)"));
        assert_eq!(vm.matches("private suspend fun foldResponse(").count(), 1);
        assert_eq!(vm.matches("effectHandlers.apply(entry.effect,").count(), 1);
        let rejected = vm.find("val message = decoded?.error").unwrap();
        let branch_end = rejected + vm[rejected..].find("private suspend fun").unwrap();
        assert!(!vm[rejected..branch_end].contains("foldResponse(applied.response)"));
        let resync = vm.find("private suspend fun resyncFrames(").unwrap();
        assert!(
            vm[resync..].contains("k.applyServerResponse(raw, emptyList()) }.response)"),
            "control: the resync fold applies the snapshot"
        );
    }

    #[test]
    fn server_leg_success_branch_never_restores() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        let fold = vm
            .find("applied.applied.forEach")
            .expect("success fold missing");
        let outer_else = vm[fold..].find("}\n                } else {").unwrap();
        assert!(!vm[fold..fold + outer_else].contains("restore("));
        let rejected = vm.find("val message = decoded?.error").unwrap();
        assert!(vm[rejected..].contains("restore(message)"));
    }

    #[test]
    fn floating_slot_is_a_full_page_non_consuming_layer() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        let at = app
            .find("floatingSlots.forEach { (name, content) ->")
            .expect("floating layer");
        let layer = &app[at..(at + 320).min(app.len())];
        assert!(layer.contains("Box(modifier = Modifier.fillMaxSize())"));
        assert!(layer.contains("SlotContent(content, Modifier.fillMaxSize()"));
        assert!(
            !layer.contains("clickable") && !layer.contains("pointerInput"),
            "layer must not consume touches"
        );
        assert!(
            !layer.contains("Modifier.align(Alignment.BottomEnd)"),
            "the renderer, not the host, positions the content"
        );
    }

    #[test]
    fn a_page_scrolls_like_the_web_document_and_publishes_its_viewport_height() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        let at = app.find("private fun PageBody(").expect("page body");
        let body = &app[at..app[at..].find("private fun PageSlots(").map_or(app.len(), |end| at + end)];
        assert!(body.contains("LocalAlmadarPageHeight provides maxHeight"));
        assert!(body.contains(".verticalScroll("));
    }

    #[test]
    fn page_body_adds_no_inset_padding_around_the_layout() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        let at = app
            .find("// Page body: sidebar + main content")
            .expect("page body");
        let end = app[at..].find("// HUD overlays").expect("hud");
        let body = &app[at..at + end];
        assert!(
            !body.contains("padding(16.dp)"),
            "the web page has no inset around its layout"
        );
        assert!(body.contains("PageBody(traitName, mainContents, viewModel)"));
    }

    #[test]
    fn floating_control_toast_overlay_keeps_its_corner_alignment() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(app.contains("Modifier.align(Alignment.TopEnd).padding(8.dp)"));
    }

    #[test]
    fn page_stamps_main_and_every_overlay_slot_by_canonical_name_without_shadowing_the_pattern_tag()
    {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        let slot_content = app.find("private fun SlotContent(").unwrap();
        let body = &app[slot_content..];
        let box_at = body
            .find("Box(modifier = if (tagged) Modifier.verificationContainer(VerificationIds.slot(slot)) else Modifier)")
            .expect("slot stamp wraps the pattern in its own Box");
        let registry_at = body.find("CorePatternRegistry.get(type)(").unwrap();
        assert!(box_at < registry_at);
        assert!(app.contains("PageBody"));
        assert!(app.contains("viewModel, \"main\")"));
        assert!(app.contains("viewModel, \"main\", tagged = false)"));
        for var in [
            "modalSlot",
            "drawerSlot",
            "sidebarSlot",
            "hudTopSlot",
            "hudBottomSlot",
            "toastSlot",
        ] {
            assert!(
                app.contains(&format!("{var}?.let {{ (name, content)"))
                    || app.contains(&format!("{var} != null")),
                "{var} not consumed with its slot name"
            );
        }
        assert!(app.contains("overlaySlots.forEach { (name, content)"));
        assert!(app.contains("floatingSlots.forEach { (name, content)"));
        assert_eq!(
            app.matches("VerificationIds.slot(").count(),
            2,
            "two stamp sites: `main` in the page body, every other slot in SlotContent"
        );
        assert!(!app.contains("VerificationIds.slot(\"modal\")"));
        assert!(!app.contains("VerificationIds.slot(\"toast\")"));
    }

    #[test]
    fn slot_content_routes_navigate_before_kernel_dispatch_and_other_events_still_dispatch() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        let nav = app
            .find("if (event == OrbitalViewModel.NAVIGATE_EVENT)")
            .unwrap();
        let route = app.find("viewModel.navigate(envelope)").unwrap();
        let other = app
            .find("viewModel.sendEvent(source, event, payload = payload)")
            .unwrap();
        assert!(nav < route && route < other);
        assert!(app[route..other].contains("} else {"));
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(vm.contains("const val NAVIGATE_EVENT = \"NAVIGATE\""));
        assert!(vm.contains("viewModelScope.launch { _navigationEvents.emit(url) }"));
        assert!(vm.contains(
            "android.util.Log.e(\"Orbital\", \"NAVIGATE dropped: no actionPayload.url\")"
        ));
    }

    /// `auth/sign-out` is a `host-ask` client effect the view model answers (G-ORB-589); the slot content no
    /// longer intercepts a `SIGN_OUT` event name, so it reaches the kernel like every other event.
    #[test]
    fn sign_out_is_a_host_ask_the_view_model_answers_not_an_event_the_slot_content_intercepts() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(
            !app.contains("signOut()") && !app.contains("SIGN_OUT_EVENT"),
            "{app}"
        );
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(!vm.contains("SIGN_OUT_EVENT"));
        assert!(
            vm.contains("EMBEDDED_TRAITS, _navigationEvents, _notifications, this::answerHostAsk, this::openExternal)")
        );
        let answer = vm
            .find(
                "fun answerHostAsk(op: String, args: List<JsonElement>, completion: JsonElement?)",
            )
            .expect("the view model answers host asks");
        let body = &vm[answer..];
        let sign_out = body.find("\"auth/sign-out\" -> {").unwrap();
        let sign_in = body
            .find("\"auth/sign-in\" -> viewModelScope.launch")
            .unwrap();
        let refuse = body
            .find("refused: this host has no action for it")
            .unwrap();
        assert!(
            sign_out < sign_in && sign_in < refuse,
            "an unknown op is refused after the ops this host answers"
        );
        let effects = generate_effect_handlers_file().content;
        assert!(
            effects.contains("\"host-ask\" -> {")
                && effects.contains(
                    "onHostAsk(op, arr.getOrNull(2)?.jsonArray ?: emptyList(), arr.getOrNull(3))"
                )
        );
    }

    /// `auth/sign-in` returns its answer to the asking trait on the route it declared (EXEC-DIST-13): a success carries
    /// the viewer and the key, a failure `{ error, kind, key }`, and a method this host cannot run fails `unavailable`.
    #[test]
    fn sign_in_is_a_host_ask_whose_answer_returns_to_the_asking_trait_on_its_declared_route() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        let at = vm
            .find("private suspend fun answerSignIn(")
            .expect("the view model answers auth/sign-in");
        let body = &vm[at..];
        assert!(
            body.contains("auth.signInWithPassword(email, password)")
                && body.contains("auth.signInWithCustomToken(token)")
        );
        assert!(
            body.contains("\"google\", \"emailLink\" -> {")
                && body.contains("kind = \"unavailable\"")
        );
        let ret = &vm[vm.find("private fun returnHostAsk(").unwrap()..];
        assert!(
            ret.contains("else declared[\"failure\"]) as? JsonPrimitive)?.contentOrNull ?: return"),
            "an undeclared route fires nothing"
        );
        assert!(ret.contains("payload[\"key\"] = JsonPrimitive(it)"));
        assert!(ret.contains("sendEvent(trait, event, JsonObject(payload), (declared[\"entityId\"] as? JsonPrimitive)?.contentOrNull)"));
    }

    /// `auth/consent` is answered by name on Android: no Custom Tabs flow is wired, so it fails `unavailable` on its failure route.
    #[test]
    fn consent_is_a_host_ask_this_host_answers_unavailable_by_name() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        let body = &vm[vm.find("fun answerHostAsk(").unwrap()..];
        let consent = body
            .find("\"auth/consent\" -> {")
            .expect("auth/consent has its own case");
        let refuse = body
            .find("refused: this host has no action for it")
            .unwrap();
        assert!(consent < refuse);
        assert!(body[consent..refuse].contains("returnHostAsk(completion, error = \"auth/consent: this host has no Custom Tabs authorization flow\", kind = \"unavailable\")"));
    }

    #[test]
    fn an_undeclared_route_is_logged_not_thrown_by_the_single_navigation_sink() {
        let app = generate_app_file(&OirModule::new("TestApp", "1.0.0")).content;
        let sink = app.find("viewModel.navigationEvents.collect").unwrap();
        let tail = &app[sink..];
        let nav = tail.find("navController.navigate(path)").unwrap();
        let catch = tail.find("catch (e: IllegalArgumentException)").unwrap();
        let log = tail.find("navigate to undeclared route $path").unwrap();
        assert!(nav < catch && catch < log);
        let effects = generate_effect_handlers_file().content;
        assert!(effects.contains("navigationEvents.emit(path)"));
    }

    #[test]
    fn initial_route_extra_is_read_in_debug_only_and_opens_through_the_navigation_sink() {
        let module = OirModule::new("TestApp", "1.0.0");
        let activity = generate_generated_activity_file(&module).content;
        let debuggable = activity.find("if (debuggable) {").unwrap();
        let read = activity
            .find(r#"intent.getStringExtra("ORBITAL_INITIAL_ROUTE")"#)
            .unwrap();
        let set_content = activity.find("setContent {").unwrap();
        assert!(debuggable < read && read < set_content);
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains("@Volatile var initialRoute: String? = null"));
        let open = vm.find("fun openInitialRoute(startRoute: String)").unwrap();
        assert!(vm[open..].contains(
            "if (route != startRoute) viewModelScope.launch { _rootReplacements.emit(route) }"
        ));
        let app = generate_app_file(&module).content;
        assert!(app.contains("LaunchedEffect(viewModel.isReady) {"));
        assert!(app.contains("if (viewModel.isReady) viewModel.openInitialRoute(\""));
    }

    #[test]
    fn start_destination_is_the_initial_page_else_the_first() {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.pages.push(OirPage::new("Home", "/home"));
        let mut scorecard = OirPage::new("Scorecard", "/scorecard");
        scorecard.is_initial = true;
        module.pages.push(scorecard);
        assert!(generate_app_file(&module)
            .content
            .contains(r#"startDestination = "/scorecard""#));
        module.pages[1].is_initial = false;
        assert!(generate_app_file(&module)
            .content
            .contains(r#"startDestination = "/home""#));
    }

    #[test]
    fn an_undeclared_route_enters_the_not_found_page_when_one_is_declared() {
        let mut module = OirModule::new("TestApp", "1.0.0");
        module.pages.push(OirPage::new("Home", "/home"));
        let sink_of = |module: &OirModule| {
            let app = generate_app_file(module).content;
            let at = app.find("viewModel.navigationEvents.collect").unwrap();
            let end = app[at..].find("rootReplacements.collect").unwrap();
            app[at..at + end].to_string()
        };
        assert!(
            !sink_of(&module).contains("navController.navigate(\"/missing\")"),
            "control: no notFound page, no fallback"
        );
        let mut missing = OirPage::new("Missing", "/missing");
        missing.is_not_found = true;
        module.pages.push(missing);
        let sink = sink_of(&module);
        let log = sink.find("navigate to undeclared route $path").unwrap();
        let fallback = sink.find("navController.navigate(\"/missing\")").unwrap();
        assert!(log < fallback);
    }

    #[test]
    fn no_initial_route_extra_means_the_sink_is_never_emitted_to() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        let open = vm.find("fun openInitialRoute(startRoute: String)").unwrap();
        let body = &vm[open..];
        let early = body
            .find("DebugLaunch.initialRoute?.takeIf { it.isNotEmpty() } ?: return")
            .unwrap();
        let emit = body.find("_rootReplacements.emit(route)").unwrap();
        assert!(early < emit);
    }

    #[test]
    fn initial_route_replaces_the_back_stack_root_instead_of_pushing() {
        let module = OirModule::new("TestApp", "1.0.0");
        let app = generate_app_file(&module).content;
        let sink = app.find("viewModel.rootReplacements.collect").unwrap();
        let tail = &app[sink..sink + app[sink..].find("LaunchedEffect(Unit)").unwrap()];
        assert!(tail.contains("navController.navigate(path) {"));
        assert!(
            tail.contains("popUpTo(navController.graph.startDestinationId) { inclusive = true }")
        );
        let vm = generate_view_model_file(&module).content;
        let open = vm.find("fun openInitialRoute(startRoute: String)").unwrap();
        assert!(
            !vm[open..open + vm[open..].find("\n    }\n").unwrap()].contains("_navigationEvents")
        );
        // Control: an ordinary navigate effect still pushes through its own sink, without popUpTo.
        let nav = app.find("viewModel.navigationEvents.collect").unwrap();
        let nav_tail = &app[nav..nav + app[nav..].find("LaunchedEffect(Unit)").unwrap()];
        assert!(nav_tail.contains("navController.navigate(path)\n"));
        assert!(!nav_tail.contains("popUpTo"));
    }

    /// Snapshots capture one fixed-width node (not the device root) with an
    /// explicit change threshold.
    #[test]
    fn pattern_snapshots_use_one_column_width_and_strict_tolerance() {
        let test = generate_pattern_snapshot_test_file().content;
        assert!(test.contains("const val COLUMN_WIDTH_DP: Int = 358"));
        assert!(test.contains(".width(COLUMN_WIDTH_DP.dp)"));
        assert!(test.contains("composeTestRule.onNodeWithTag(HOST_TAG).captureRoboImage("));
        assert!(test.contains("RoborazziOptions.CompareOptions(changeThreshold = 0.01f)"));
        // Control: the full-device root capture is gone.
        assert!(!test.contains("onRoot()"));
        assert!(!test.contains("fillMaxSize"));
    }

    /// G-PATTERN-SYNC-029: an extra snapshot renders `image` with an SVG data-URI source, so the
    /// SVG decoder is proven by pixels; it waits for Coil's off-thread decode before capturing.
    #[test]
    fn svg_image_snapshot_is_an_extra_that_renders_the_image_pattern_and_awaits_the_decode() {
        let test = generate_pattern_snapshot_test_file().content;
        assert!(test.contains("assertPatternSnapshot(\"image-svg\", \"image\", stageAsset(EXTRA_IMAGE_SVG, \".svg\", \"image/svg+xml\", EXTRA_IMAGE_SVG_ASSET), awaitImages = true)"));
        assert!(
            test.contains("<svg xmlns="),
            "the SVG markup is embedded and staged to a .svg file Coil reads by MIME type"
        );
        assert!(
            !test.contains("data:image/svg+xml"),
            "Coil 2 has no data-URI fetcher"
        );
        assert!(test.contains("awaitAsyncImages()"));
        // Control: every generated fixture snapshot still names its own pattern for both file and renderer.
        assert!(test.contains("assertPatternSnapshot(\"alert\", \"alert\", FIXTURE_ALERT)"));
        assert!(!test
            .contains("assertPatternSnapshot(\"alert\", \"alert\", FIXTURE_ALERT, awaitImages"));
        // Control: the decode wait is opt-in per snapshot, not applied to every pattern.
        assert_eq!(
            test.matches("awaitAsyncImages()").count(),
            2,
            "the declaration and the one gated call"
        );
        assert_eq!(
            test.matches("awaitImages = true").count(),
            1,
            "only the SVG extra opts in"
        );
    }

    /// G-ORB-174: a composition-frame loop drives the kernel's tick clock; its output folds
    /// through the dispatch fold (`foldDispatch`) a tapped event also uses.
    #[test]
    fn frame_loop_calls_the_kernel_frame_api_and_folds_through_the_dispatch_fold() {
        let vm = generate_view_model_file(&OirModule::new("TestApp", "1.0.0")).content;
        assert!(vm.contains("k.frame(nowMs)"));
        let fold = vm.find("private suspend fun foldFrame(").unwrap();
        let body = &vm[fold..fold + vm[fold..].find("\n    }\n").unwrap()];
        assert!(body.contains("foldResponse(frame.response)"));
        assert!(body.contains("foldDispatch(it.trait, it.dispatch)"));
        assert_eq!(
            vm.matches("private suspend fun foldDispatch(").count(),
            1,
            "one dispatch fold"
        );
        let send = vm.find("fun sendEvent(").unwrap();
        let send_body = &vm[send..send + vm[send..].find("\n    }\n").unwrap()];
        assert!(
            send_body.contains("foldDispatch(trait, result)"),
            "a tap folds through the same function"
        );
        assert_eq!(vm.matches("private suspend fun foldResponse(").count(), 1);
    }

    #[test]
    fn frame_loop_runs_only_with_ticks_in_the_resumed_state_and_pauses_in_finally() {
        let module = OirModule::new("TestApp", "1.0.0");
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains("hasTicks = created.tickCount > 0"));
        let app = generate_app_file(&module).content;
        let gate = app
            .find("if (!viewModel.isReady || !viewModel.hasTicks) return@LaunchedEffect")
            .unwrap();
        let repeat = app
            .find("repeatOnLifecycle(Lifecycle.State.RESUMED)")
            .unwrap();
        let resume = app.find("viewModel.frameResume()").unwrap();
        let frames = app.find("withFrameNanos { it / 1_000_000L }").unwrap();
        let run = app.find("viewModel.runFrame(nowMs)").unwrap();
        let pause = app.find("viewModel.framePause()").unwrap();
        assert!(gate < repeat && repeat < resume && resume < frames && frames < run && run < pause);
        let finally = app.find("} finally {").unwrap();
        assert!(
            finally < pause,
            "the pause runs when the lifecycle leaves RESUMED or the effect cancels"
        );
    }

    #[test]
    fn kernel_bridge_wraps_the_frame_api() {
        let bridge = include_str!("../renderers/compose/renderers/bridge/OrbitalKernelBridge.kt");
        for sym in [
            "nativeFrame",
            "nativeFramePause",
            "nativeFrameResume",
            "nativeTickCount",
        ] {
            assert!(bridge.contains(&format!("external fun {sym}(")), "{sym}");
        }
        assert!(bridge.contains("fun frame(nowMs: Long): KernelFrameOutcome"));
    }

    #[test]
    fn a_live_trait_view_reports_its_presence_to_the_kernel_from_its_compose_lifecycle() {
        let module = OirModule::new("TestApp", "1.0.0");
        let app = generate_app_file(&module).content;
        assert!(app.contains("import androidx.compose.runtime.DisposableEffect"));
        assert!(app.contains("viewModel.setTraitOnScreen(name, true)"));
        assert!(app.contains("onDispose { viewModel.setTraitOnScreen(name, false) }"));
        let vm = generate_view_model_file(&module).content;
        assert!(vm.contains("kernel?.setTraitOnScreen(traitName, onScreen)"));
    }

    #[test]
    fn a_payload_key_not_marked_required_renders_nullable_with_a_null_default() {
        let mut module = payload_module();
        module.traits[0].events[0]
            .payload_required_fields
            .remove("size");
        let content = events_kt(&module);
        assert!(
            content.contains("    val size: Double? = null,"),
            "{content}"
        );
        assert!(
            content.contains("    val text: String,"),
            "control: a `!` key stays required: {content}"
        );
    }

    #[test]
    fn a_literal_union_payload_field_hoists_a_context_named_enum_not_the_literal_text() {
        let mut module = payload_module();
        module.traits[0].events[0]
            .payload_schema
            .as_mut()
            .expect("CHUNK payload")
            .insert(
                "kind".into(),
                OirType::Enum {
                    name: "\"a\" | \"b\"".into(),
                },
            );
        module.traits[0].events[0]
            .payload_required_fields
            .insert("kind".into());
        let content = events_kt(&module);
        assert!(
            content.contains("enum class ChunkCHUNKPayloadKind {"),
            "{content}"
        );
        assert!(
            content.contains("    val kind: ChunkCHUNKPayloadKind,\n"),
            "{content}"
        );
        assert!(
            !content.contains("\"a\" | \"b\""),
            "the literal text is never a type: {content}"
        );
    }

    #[test]
    fn an_operator_or_dotted_literal_member_is_a_distinct_legal_kotlin_identifier() {
        let values: Vec<String> = ["==", "!=", "127.0.0.1", "inProgress"]
            .iter()
            .map(|v| v.to_string())
            .collect();
        let decl = kotlin_enum_decl("Op", &values);
        for member in [
            "__3d__3d_",
            "__21__3d_",
            "_127_2e_0_2e_0_2e_1",
            "InProgress",
        ] {
            assert!(decl.contains(&format!("\n    {member}")), "{decl}");
        }
        assert!(
            decl.contains("@SerialName(\"==\")"),
            "the wire value stays the literal: {decl}"
        );
        assert_eq!(
            KotlinLiteral { union_name: "Op" }.enum_member("Op", "!="),
            "Op.__21__3d_",
            "a reference spells the member the declaration does"
        );
    }

    #[test]
    fn a_text_default_of_a_node_field_is_a_json_primitive() {
        use orbital_core_base::ir::OirValue;
        let text = OirValue::String("Ticket details".into());
        assert_eq!(
            render_default(
                &KotlinLiteral { union_name: "Ctx" },
                &text,
                &OirType::Node,
                None
            ),
            Ok(Some(
                "kotlinx.serialization.json.JsonPrimitive(\"Ticket details\")".to_string()
            ))
        );
        assert_eq!(
            render_default(
                &KotlinLiteral { union_name: "Ctx" },
                &text,
                &OirType::String,
                None
            ),
            Ok(Some("\"Ticket details\"".to_string())),
            "control: a string field keeps its plain string literal"
        );
        assert!(
            render_default(
                &KotlinLiteral { union_name: "Ctx" },
                &OirValue::Number(1.0),
                &OirType::Node,
                None
            )
            .is_err(),
            "control: a number is not a text node"
        );
    }

    #[test]
    fn an_entity_id_is_optional_because_a_create_carries_none_until_the_store_mints_it() {
        let mut entity = OirEntity::new("Ticket");
        let mut subject = OirField::new("subject", OirType::String);
        subject.required = true;
        entity.fields.push(subject);
        let content = generate_entity(&entity);
        assert!(
            content.contains("    val id: String? = null,\n"),
            "{content}"
        );
        assert!(
            content.contains("val subject: String,\n"),
            "control: a required field stays required: {content}"
        );
    }

    #[test]
    fn a_map_default_renders_as_a_kotlin_map_of() {
        use orbital_core_base::ir::{render_default, OirType, OirValue};
        let lit = KotlinLiteral { union_name: "Ctx" };
        let ty = OirType::Map {
            key: Box::new(OirType::String),
            value: Box::new(OirType::Array {
                inner: Box::new(OirType::Number),
            }),
        };
        assert_eq!(
            render_default(&lit, &OirValue::Object(Default::default()), &ty, None),
            Ok(Some("mapOf()".to_string()))
        );
        let mut fields = orbital_core_base::ir::types::OirObject::default();
        fields.insert(
            "open".to_string(),
            OirValue::Array(vec![OirValue::Number(1.0)]),
        );
        assert_eq!(
            render_default(&lit, &OirValue::Object(fields), &ty, None),
            Ok(Some("mapOf(\"open\" to listOf(1.0))".to_string()))
        );
        let st = OirType::Struct {
            additional: None,
            fields: vec![orbital_core_base::ir::OirField::new("id", OirType::String)].into(),
        };
        assert_eq!(
            render_default(&lit, &OirValue::Object(Default::default()), &st, None),
            Ok(None),
            "control: a struct default still declines"
        );
    }

    #[test]
    fn a_list_of_literal_union_members_names_the_hoisted_context_enum() {
        let ty = OirType::Array {
            inner: Box::new(OirType::Enum {
                name: "\"text\" | \"list\"".into(),
            }),
        };
        let value = OirValue::Array(vec![
            OirValue::String("text".into()),
            OirValue::String("list".into()),
        ]);
        let rendered = render_default(
            &KotlinLiteral {
                union_name: "IndexConfigPartKinds",
            },
            &value,
            &ty,
            None,
        );
        assert_eq!(
            rendered.unwrap().unwrap(),
            "listOf(IndexConfigPartKinds.Text, IndexConfigPartKinds.List)"
        );
        let named = render_default(
            &KotlinLiteral { union_name: "Ctx" },
            &OirValue::String("on".into()),
            &OirType::Enum {
                name: "Mode".into(),
            },
            None,
        );
        assert_eq!(
            named.unwrap().unwrap(),
            "Mode.On",
            "control: a named enum keeps its own name"
        );
    }
}
