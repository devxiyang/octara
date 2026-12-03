//! Shared diagnostic codes for failures and warnings detected at runtime.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// A registered diagnostic and the rule behind it.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Code {
    pub id: &'static str,
    pub severity: Severity,
    pub summary: &'static str,
    pub cause: &'static str,
    pub doc: &'static str,
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id)
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    #[serde(with = "code_id")]
    pub code: &'static Code,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

impl Diagnostic {
    pub fn new(code: &'static Code, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), location: None }
    }

    pub fn severity(&self) -> Severity {
        self.code.severity
    }
}

mod code_id {
    use super::{Code, codes};
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub(super) fn serialize<S: Serializer>(code: &&Code, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(code.id)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<&'static Code, D::Error> {
        let id = String::deserialize(deserializer)?;
        codes::lookup(&id).ok_or_else(|| D::Error::custom(format!("unknown diagnostic code `{id}`")))
    }
}

/// The registry used by the runtime and its inspection tools.
pub mod codes {
    use super::{Code, Severity};

    macro_rules! register {
        ($($name:ident: $severity:ident, $summary:literal, $cause:literal, $doc:literal;)*) => {
            $(
                #[doc = $summary]
                pub static $name: Code = Code {
                    id: stringify!($name),
                    severity: Severity::$severity,
                    summary: $summary,
                    cause: $cause,
                    doc: $doc,
                };
            )*
            pub static ALL: &[&Code] = &[$(&$name),*];
        };
    }

    pub fn lookup(id: &str) -> Option<&'static Code> {
        ALL.iter().copied().find(|code| code.id == id)
    }

    register! {
        CYCLE: Error,
            "A reactive computation depends on its own output.",
            "A dynamic read reaches a computation already on the evaluation stack.",
            "octara::runtime::cycle";
        FLUSH_RUNAWAY: Error,
            "Reactive updates exhausted the cycle budget.",
            "Post-commit effects keep writing values that cause more effects to run.",
            "octara::runtime::cycle";
        LAYOUT_LOOP: Warning,
            "A window did not settle within the projection round budget.",
            "Geometry feedback changed state that kept invalidating the inputs to layout.",
            "octara::runtime::cycle";
        READ_DISPOSED: Error,
            "A reactive handle was read after its owning scope was disposed.",
            "A copy of the handle survived the runtime allocation it names.",
            "octara::runtime::cycle";
        WRITE_DISPOSED: Error,
            "A reactive handle was written after its owning scope was disposed.",
            "A queued task or handler retained a handle to state whose scope retired.",
            "octara::runtime::cycle";
        WRONG_RUNTIME: Error,
            "A reactive handle was used with a different application.",
            "A handle names a slot and generation in one runtime namespace.",
            "octara::runtime::cycle";
        DUPLICATE_PERSISTED_KEY: Error,
            "A scope declared the same persisted key more than once.",
            "A persisted key must uniquely identify one value within its structural owner.",
            "octara::runtime::cycle";
        PERSISTED_TYPE_CHANGED: Warning,
            "A persisted key was requested with a different type.",
            "The stored value's type differs from the type declared for this key.",
            "octara::runtime::cycle";
        DUPLICATE_ROW_KEY: Error,
            "Two rows in one structural region have the same key.",
            "A keyed region uses each key to identify exactly one row.",
            "octara::runtime::cycle";
        LIST_ITEM_UNAVAILABLE: Error,
            "A retained row read a key absent from its current source.",
            "Row inputs read from the current collection, so a removed key cannot supply its previous value.",
            "octara::runtime::cycle";
        JOIN_FANOUT: Warning,
            "A join change invalidated many rows on the opposite side.",
            "Many rows share the same join key and must each update when its match changes.",
            "octara::runtime::cycle";
        STALE_TARGET: Error,
            "An input target no longer names its original receiver.",
            "The window, tree incarnation, node, or editor session changed since the target was chosen.",
            "octara::inspect";
        INSPECT_PROTOCOL: Error,
            "An inspection request uses an unsupported protocol version.",
            "The request must name the protocol version accepted by the inspection host.",
            "octara::inspect";
        INSPECT_REQUEST: Error,
            "An inspection request could not be decoded.",
            "The request is malformed or it exceeds the transport's input limit.",
            "octara::inspect";
        INSPECT_RESPONSE: Error,
            "An inspection response could not be encoded.",
            "The receipt payload is invalid or it exceeds the transport's output limit.",
            "octara::inspect";
        INSPECT_RESTART_UNAVAILABLE: Error,
            "The inspection host refused a development restart command.",
            "Only a dev host provides restart state export and shutdown commands.",
            "octara::inspect";
        INSPECT_DEVTOOLS_UNAVAILABLE: Error,
            "The inspection host does not enable DevTools.",
            "Live editing and development observations require a debug inspection session.",
            "octara::inspect";
        INSPECT_PATCH_INVALID: Error,
            "An inspection patch contains an invalid override.",
            "The patch names an unknown token or supplies values outside the supported range.",
            "octara::inspect";
        INSPECT_SHADER_PATCH: Error,
            "An author shader patch could not be applied.",
            "The renderer could not compile or install the shader for the selected drawing.",
            "octara::inspect";
        INSPECT_REPRO_UNAVAILABLE: Error,
            "The inspection host is unable to record a reproduction.",
            "Recording requires a debug inspection host with an application entry point.",
            "octara::inspect";
        INSPECT_REPRO_FAILED: Error,
            "The reproduction could not be captured or verified.",
            "The recording may be incomplete, contain redacted input, or differ from the replayed application.",
            "octara::inspect";
        CLIPPED_TEXT: Warning,
            "A text element is clipped at its settled layout size.",
            "The host truncated the text with an ellipsis or a line limit.",
            "octara::inspect";
        MISSING_SEMANTICS: Error,
            "An interactive element has no accessible name.",
            "The element has no nonblank label, text alternative, or usable labeling relationship.",
            "octara::inspect";
        DEAD_FOCUS_TARGET: Warning,
            "A focus target cannot be reached in the settled window.",
            "The target is hidden, inert, has empty bounds, or is outside the active modal.",
            "octara::inspect";
        BUILD_MISMATCH: Error,
            "The inspected process differs from the launch receipt.",
            "The process identifier or executable digest in the Inspector response differs from the expected build.",
            "octara::inspect";
        INPUT_REJECTED: Warning,
            "The action cannot be delivered to the requested target.",
            "The current hit, focus, modal scope, or input payload does not accept the action.",
            "octara::inspect";
        CAPTURE_UNAVAILABLE: Warning,
            "The host cannot capture the requested frame.",
            "The requested capture has no available presentation or painting source.",
            "octara::inspect";
        UNSUPPORTED_GPU_HARDWARE: Error,
            "The GPU or operating system does not meet Octara's rendering requirements.",
            "Apple requires Apple7 or later and macOS 15.4 or iOS 18.4 or later. The Vulkan 1.3 Modern Profile requires 16,384 bindless sampled-image slots, buffer device addresses, subgroup size 16 or greater with basic, ballot, arithmetic and shuffle operations, 256 compute workgroup invocations, native FP16, dynamic rendering, synchronization2, scalar block layout, indirect draw counts and timeline semaphores.",
            "octara::render::hardware_floor";
        PROJECTIVE_NATIVE_TRANSFORM: Warning,
            "The native renderer used the affine placement for a projective transform.",
            "The authored transform changes perspective across the element's plane. Native frame streams carry affine transforms; a custom pass can author projective painting.",
            "octara::render::transforms";
        LEGACY_CUSTOM_PAINT: Warning,
            "The native renderer omitted a legacy shader program.",
            "Direct native rendering uses CustomPass with a supported scoped backend encoder and explicit frame bindings.",
            "octara::render::custom_pass";
        NOT_SETTLED: Warning,
            "The requested window has an incomplete update.",
            "Pending work or a failed projection prevented publication of a new settled frame.",
            "octara::runtime::cycle";
        APP_FAILED: Error,
            "An application operation panicked and the runtime stopped publishing updates.",
            "A panic can leave application values partially changed. Shut down this application and create a new one.",
            "octara::runtime::cycle";
        DUPLICATE_MODULE: Error,
            "The application registered more than one module with the same ID.",
            "Each registered module must declare a unique ID within the application.",
            "octara::host::window";
        MODULE_INSTALL_FAILED: Error,
            "The application could not install a registered module.",
            "The module returned an error during installation.",
            "octara::host::window";
        KEYCHAIN_ENTITLEMENT_MISSING: Error,
            "The Data Protection Keychain requires a Keychain access entitlement.",
            "Sign the application with a valid keychain-access-groups entitlement.",
            "octara::host::window";
        PREPARED_APP_MISMATCH: Error,
            "The prepared application was mounted into a different runtime.",
            "Use the same application instance for preparation and mounting.",
            "octara::host::window";
        MODULE_MANIFEST_INVALID: Error,
            "A module manifest could not be validated.",
            "Check the manifest schema and the type of every declared value.",
            "octara::host::window";
        MODULE_VARIABLE_MISSING: Error,
            "A module manifest requires an application configuration value.",
            "Set the named variable in the module's table in octara.toml.",
            "octara::host::window";
        MODULE_MANIFEST_CONFLICT: Error,
            "Two modules require different values for the same application setting.",
            "Resolve the conflicting module declarations before merging the manifests.",
            "octara::host::window";
        APP_PACKAGE_INVALID: Error,
            "Application packaging configuration could not be validated.",
            "Check the application settings, asset paths, and platform declarations in octara.toml.",
            "octara::host::window";
        BUNDLE_TOOL_MISSING: Error,
            "An external tool required to build the application bundle is unavailable.",
            "Install the tool named in the diagnostic and add it to PATH.",
            "octara::host::window";
        BUNDLE_TOOL_FAILED: Error,
            "An external packaging tool could not finish.",
            "Check the tool output and whether the installed tool supports the target.",
            "octara::host::window";
        BUNDLE_WEB_UNOPTIMIZED: Warning,
            "The Web bundle contains unoptimized WebAssembly.",
            "Install Binaryen to optimize the generated WebAssembly with wasm-opt.",
            "octara::host::window";
        NATIVE_VIEW_MOUNT_FAILED: Warning,
            "A registered native view could not mount.",
            "Its factory is unavailable on this host or could not create the view.",
            "octara::host::window";
        MISSING_THEME_TOKEN: Warning,
            "An element references a token missing from its theme.",
            "The active theme does not define a value for that token.",
            "octara::kit::parts";
        ELEMENT_CONTENT: Error,
            "An operation is incompatible with the target's content or ownership.",
            "Atomic content has a specific node kind, and authored children may only be placed in containers.",
            "octara::runtime::cycle";
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn registry_codes_are_unique_and_diagnostics_round_trip_by_id() {
        let mut ids = HashSet::new();
        for code in codes::ALL {
            assert!(ids.insert(code.id), "duplicate diagnostic code {code}");
            assert_eq!(codes::lookup(code.id), Some(*code));
        }
        let diagnostic = Diagnostic::new(&codes::STALE_TARGET, "target's tree was replaced");
        let value = serde_json::to_value(&diagnostic).unwrap();
        assert_eq!(value["code"], "STALE_TARGET");
        assert_eq!(serde_json::from_value::<Diagnostic>(value).unwrap(), diagnostic);
    }
}
