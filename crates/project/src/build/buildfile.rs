//! `BUILD.buri` and `REPO.buri`, typed.
//!
//! The normative schemas are `crates/docs/src/docs/reference/schema/build.proto` and
//! `repo.proto`. This module is the reader for them: it walks the textproto
//! tree and produces typed values, rejecting an unknown field with a line
//! number rather than ignoring it. That is the point of the schema being a real
//! artifact — a typo in a field name is an error, not a silent no-op.

use crate::build::textproto::{self, Document, Message, Value};
use crate::build::workspace::PackageId;
use crate::diagnostics::{Diagnostic, FileId, Span};

/// The top level of a `BUILD.buri`, and the top level of a `REPO.buri`.
///
/// The one place a known-field list is not `textproto::schema_order`: the
/// formatter cannot tell the two kinds of file apart, so it carries their
/// union, while the reader must refuse a `tag` in a build file. The test at
/// the bottom of this module holds the union to these two halves.
const BUILD_FILE_RULES: &[&str] = &["library", "binary", "tool", "platform"];
const REPO_FILE_RULES: &[&str] = &["tag", "lint", "language", "cache_directory"];

#[derive(Clone, Debug)]
pub struct Spanned<T> {
    pub value: T,
    pub span: Span,
}

impl<T> Spanned<T> {
    pub fn new(value: T, span: Span) -> Spanned<T> {
        Spanned { value, span }
    }
}

impl<T: Default> Default for Spanned<T> {
    fn default() -> Spanned<T> {
        Spanned {
            value: T::default(),
            span: Span::NONE,
        }
    }
}

impl<T: PartialEq> PartialEq for Spanned<T> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

/// What gets built: a bundled platform, with `native` split by operating
/// system because a backend needs to know which one.
///
/// A build file never names one of these. It names a platform (`"native"`,
/// `"node"`, `"web"`) and, for `native`, a variant; [`Output`] turns that
/// into one of these.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub enum Platform {
    Linux,
    Macos,
    /// `node`.
    Js,
    /// A page in a browser. The artifact is JavaScript, so it is built by the
    /// same backend `Js` is, but it is a different *platform* because a
    /// platform is the set of effects its host exports: `Web` grants the
    /// reactive graph, and grants no filesystem, no standard input, no
    /// environment and no process to exit.
    Web,
}

impl Platform {
    /// The spelling used in `--output=`, in artifact paths, in messages, and
    /// in a build file.
    pub fn slug(self) -> &'static str {
        self.bundled().name()
    }

    /// The bundled platform a build file names to get this one.
    pub fn bundled(self) -> PlatformName {
        match self {
            Platform::Linux | Platform::Macos => PlatformName::Native,
            Platform::Js => PlatformName::Node,
            Platform::Web => PlatformName::Web,
        }
    }

    /// `linux`, `macos`, `node`: the operating system for a native platform,
    /// for a message about a machine.
    pub fn machine(self) -> &'static str {
        self.os().unwrap_or(self.slug())
    }

    /// The operating system half of a `native` variant.
    pub fn os(self) -> Option<&'static str> {
        match self {
            Platform::Linux => Some("linux"),
            Platform::Macos => Some("macos"),
            Platform::Js | Platform::Web => None,
        }
    }

    /// The backend that builds this platform's artifact.
    pub fn backend(self) -> Backend {
        match self {
            Platform::Linux | Platform::Macos => Backend::Native,
            Platform::Js | Platform::Web => Backend::Js,
        }
    }

    /// Whether this platform's artifact is JavaScript: emitted by the `js`
    /// backend, written as an `.mjs`, linked by nothing.
    pub fn is_javascript(self) -> bool {
        self.backend() == Backend::Js
    }

    /// Whether this platform is built by a native backend, linked, and run as
    /// a process.
    pub fn is_native(self) -> bool {
        self.backend() == Backend::Native
    }

    pub const ALL: [Platform; 4] = [
        Platform::Linux,
        Platform::Macos,
        Platform::Js,
        Platform::Web,
    ];

    /// `native, node, web`: the bundled platforms, as a diagnostic lists them.
    pub fn names_phrase() -> String {
        PlatformName::BUNDLED
            .iter()
            .map(|p| p.name())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// How a program is compiled. Closed: a backend is built into the CLI.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub enum Backend {
    Native,
    Js,
}

impl Backend {
    pub fn parse(s: &str) -> Option<Backend> {
        Some(match s {
            "NATIVE" => Backend::Native,
            "JS" => Backend::Js,
            _ => return None,
        })
    }

    pub fn proto(self) -> &'static str {
        match self {
            Backend::Native => "NATIVE",
            Backend::Js => "JS",
        }
    }

    const NAMES: &'static [&'static str] = &["NATIVE", "JS"];

    /// The platforms this backend builds.
    pub fn platforms(self) -> &'static [Platform] {
        match self {
            Backend::Native => &[Platform::Linux, Platform::Macos],
            Backend::Js => &[Platform::Js, Platform::Web],
        }
    }
}

/// A platform as a build file names it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub enum PlatformName {
    Native,
    Node,
    Web,
}

impl PlatformName {
    pub const BUNDLED: [PlatformName; 3] =
        [PlatformName::Native, PlatformName::Node, PlatformName::Web];

    /// A bundled platform by its bare name.
    pub fn bundled(s: &str) -> Option<PlatformName> {
        PlatformName::BUNDLED.into_iter().find(|p| p.name() == s)
    }

    pub fn name(self) -> &'static str {
        match self {
            PlatformName::Native => "native",
            PlatformName::Node => "node",
            PlatformName::Web => "web",
        }
    }

    /// The host type the platform's `platform.buri` declares.
    pub fn host(self) -> &'static str {
        match self {
            PlatformName::Native => "NativeHost",
            PlatformName::Node => "NodeHost",
            PlatformName::Web => "WebHost",
        }
    }

    /// What an output the CLI makes up for it builds: `native` builds the
    /// host's.
    pub fn host_platform(self) -> Platform {
        match self {
            PlatformName::Native => host_native_platform(),
            PlatformName::Node => Platform::Js,
            PlatformName::Web => Platform::Web,
        }
    }

    /// What gets built for it.
    pub fn platforms(self) -> &'static [Platform] {
        match self {
            PlatformName::Native => &[Platform::Linux, Platform::Macos],
            PlatformName::Node => &[Platform::Js],
            PlatformName::Web => &[Platform::Web],
        }
    }

    /// The platform's rule.
    pub fn rule(self) -> &'static PlatformRule {
        crate::build::platforms::bundled(self)
    }

    /// The variants an output picks between. Empty when there are none.
    pub fn variants(self) -> Vec<&'static str> {
        self.rule().variants()
    }

    /// Whether an output must name a variant.
    pub fn variant_required(self) -> bool {
        self.rule().variant_required()
    }

    /// The names of the platform's entries.
    pub fn entries(self) -> Vec<&'static str> {
        self.rule().entry_names()
    }
}

/// The architecture this toolchain is running on, or `None` on one no `Arch`
/// names.
pub fn host_arch() -> Option<Arch> {
    if cfg!(target_arch = "x86_64") {
        Some(Arch::X86_64)
    } else if cfg!(target_arch = "aarch64") {
        Some(Arch::Arm64)
    } else {
        None
    }
}

/// The platform this toolchain is running on, or `None` where there is no
/// native backend and no runtime archive anyway.
pub fn host_platform() -> Option<Platform> {
    if cfg!(target_os = "macos") {
        Some(Platform::Macos)
    } else if cfg!(target_os = "linux") {
        Some(Platform::Linux)
    } else {
        None
    }
}

/// The platform a *test suite* is checked against when it names none. A suite
/// runs once, on the host platform (TAGS.md, "Tags and tests"), and the host
/// is this machine — code tagged for the machine it was written for is not
/// being asked to run in a browser just because the backend emits JavaScript.
///
/// Unconditional, unlike `driver::host_platform`, and the difference is the point:
/// this one answers "which machine is this", which is a fact about the machine,
/// and the other answers "what can this toolchain produce for it", which is a
/// fact about the toolchain. A suite tagged `macos` is macOS code on a macOS
/// host whether or not a native backend is compiled in.
pub fn host_native_platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::Macos
    } else {
        Platform::Linux
    }
}

/// A platform as a library's or a tag's `platforms` list names it.
#[derive(Clone, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub enum PlatformRef {
    /// `"native"`, `"node"`, `"web"`.
    Bundled(PlatformName),
    /// `"//platform/cloudflare_worker"`. The rule is in another build file, so
    /// the workspace checks the label once every build file is read.
    Repository(String),
}

impl PlatformRef {
    /// As written: `web`, `//platform/cloudflare_worker`.
    pub fn name(&self) -> &str {
        match self {
            PlatformRef::Bundled(p) => p.name(),
            PlatformRef::Repository(label) => label,
        }
    }

    /// Whether this names the platform `output` is built for.
    pub fn names(&self, output: &OutputPlatform) -> bool {
        match (self, output) {
            (PlatformRef::Bundled(p), OutputPlatform::Bundled(built)) => {
                p.platforms().contains(built)
            }
            (PlatformRef::Repository(label), OutputPlatform::Repository { platform, .. }) => {
                *label == platform.label
            }
            _ => false,
        }
    }
}

/// What an output is built for, as a library's and a tag's lists see it: a
/// bundled platform, or a repository's own by label with the backend that
/// builds the entry.
#[derive(Clone, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub enum OutputPlatform {
    Bundled(Platform),
    Repository {
        platform: RepoPlatform,
        backend: Backend,
    },
}

/// A repository's own platform, a `platform` rule under `//platform/`, as
/// loading resolved a label to it: its package and its rule.
///
/// Equal, ordered and hashed by its label, because a label names one platform.
#[derive(Clone, Debug)]
pub struct RepoPlatform {
    /// `//platform/cloudflare_worker`.
    pub label: String,
    pub package: PackageId,
    pub rule: std::sync::Arc<PlatformRule>,
}

impl PartialEq for RepoPlatform {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label
    }
}

impl Eq for RepoPlatform {}

impl PartialOrd for RepoPlatform {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RepoPlatform {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.label.cmp(&other.label)
    }
}

impl std::hash::Hash for RepoPlatform {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.label.hash(state);
    }
}

impl OutputPlatform {
    pub fn backend(&self) -> Backend {
        match self {
            OutputPlatform::Bundled(p) => p.backend(),
            OutputPlatform::Repository { backend, .. } => *backend,
        }
    }

    /// `native`, `web`, `//platform/cloudflare_worker`: as a message names it.
    pub fn name(&self) -> &str {
        match self {
            OutputPlatform::Bundled(p) => p.slug(),
            OutputPlatform::Repository { platform, .. } => &platform.label,
        }
    }
}

/// The two lists a library, a tag's `requires` and a tag's `forbids` write:
/// `backends` and `platforms`.
#[derive(Clone, Debug, Default)]
pub struct Admitted {
    pub backends: Vec<Spanned<Backend>>,
    pub platforms: Vec<Spanned<PlatformRef>>,
}

impl Admitted {
    /// Whether every list written admits `platform`. Nothing written admits
    /// everything. A backend admits every platform it builds, a repository's
    /// own included.
    pub fn admits(&self, platform: &OutputPlatform) -> bool {
        (self.backends.is_empty() || self.backends.iter().any(|b| b.value == platform.backend()))
            && (self.platforms.is_empty() || self.platforms.iter().any(|p| p.value.names(platform)))
    }

    /// The word written for `platform` in either list, if one names it.
    pub fn naming(&self, platform: &OutputPlatform) -> Option<&str> {
        let backend = self.backends.iter().find(|b| b.value == platform.backend());
        let named = self.platforms.iter().find(|p| p.value.names(platform));
        backend
            .map(|b| b.value.proto())
            .or(named.map(|p| p.value.name()))
    }

    /// `backends NATIVE`, `platforms web`: the lists as a note writes them.
    pub fn phrase(&self) -> String {
        let mut parts = Vec::new();
        if !self.backends.is_empty() {
            let names: Vec<&str> = self.backends.iter().map(|b| b.value.proto()).collect();
            parts.push(format!("backends {}", names.join(", ")));
        }
        if !self.platforms.is_empty() {
            let names: Vec<&str> = self.platforms.iter().map(|p| p.value.name()).collect();
            parts.push(format!("platforms {}", names.join(", ")));
        }
        parts.join(" and ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub enum Arch {
    X86_64,
    Arm64,
}

impl Arch {
    pub fn parse(s: &str) -> Option<Arch> {
        Some(match s {
            "x86_64" => Arch::X86_64,
            "arm64" => Arch::Arm64,
            _ => return None,
        })
    }

    pub fn slug(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Arm64 => "arm64",
        }
    }
}

/// A platform that produces a machine artifact.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NativePlatform {
    Linux,
    Macos,
}

impl NativePlatform {
    pub fn platform(self) -> Platform {
        match self {
            NativePlatform::Linux => Platform::Linux,
            NativePlatform::Macos => Platform::Macos,
        }
    }
}

/// `linux-arm64` as the operating system and architecture it names, or `None`
/// for anything that isn't `<os>-<arch>`.
pub fn native_variant(variant: &str) -> Option<(NativePlatform, Arch)> {
    let (os, arch) = variant.split_once('-')?;
    let os = match os {
        "linux" => NativePlatform::Linux,
        "macos" => NativePlatform::Macos,
        _ => return None,
    };
    Some((os, Arch::parse(arch)?))
}

/// What an output is built for. Only a native build has an `arch`: it is the
/// half of the variant after the operating system.
#[derive(Clone, Debug)]
pub enum OutputTarget {
    /// `arch` is `None` for an output the CLI made up, which builds for the
    /// host's architecture.
    Native {
        platform: NativePlatform,
        arch: Option<Spanned<Arch>>,
    },
    Js,
    Web,
}

/// One entry of a binary's `outputs`.
#[derive(Clone, Debug)]
pub struct Output {
    pub target: OutputTarget,
    pub artifact_name: Option<Spanned<String>>,
    /// The function filling the platform's entry, where `entries` names one.
    /// `None` is the function named after the entry.
    pub entry: Option<Spanned<String>>,
    /// The repository platform this output names, `//platform/<name>`, or
    /// `None` for a bundled one.
    pub custom: Option<CustomPlatform>,
    pub span: Span,
}

/// An output of a repository's own platform, as written.
///
/// The reader cannot check one: the rule is in another build file. So it keeps
/// what was written, and the workspace checks it once every build file is
/// read, turning it into one [`Output`] per entry of the platform.
#[derive(Clone, Debug)]
pub struct WrittenOutput {
    /// How many of the binary's other outputs were written before it, so the
    /// outputs it becomes keep their place.
    pub at: usize,
    /// `//platform/cloudflare_worker`, where it was written.
    pub label: Spanned<String>,
    /// The `variant`, as written.
    pub variant: Option<Spanned<String>>,
    /// The `entries`, as written: the platform's entry, and the function
    /// filling it.
    pub entries: Vec<WrittenEntry>,
    pub artifact_name: Option<Spanned<String>>,
    pub span: Span,
}

/// An output of a repository's own platform, a `platform` rule under
/// `//platform/`, for one of the platform's entries.
#[derive(Clone, Debug)]
pub struct CustomPlatform {
    /// `//platform/cloudflare_worker`, where it was written.
    pub label: Spanned<String>,
    /// The `variant`, as written.
    pub variant: Option<Spanned<String>>,
    /// The platform's entry this output builds: `fetch`.
    pub point: String,
    /// The backend that entry is built by.
    pub backend: Backend,
    /// The entry's `js` file, package-relative to the platform, where it has
    /// one.
    pub js: Option<String>,
    /// For a multi-handler JS entry (`handlers: ["fetch", "scheduled"]`), each
    /// `(handler_name, binary_fn_name)` pair this output exports on
    /// `$buri$program`. `None` for a single-handler entry.
    pub handlers: Option<Box<Vec<(String, String)>>>,
    /// The platform the label names.
    pub platform: RepoPlatform,
}

impl CustomPlatform {
    /// `cloudflare_worker`: the platform's directory under `platform/`.
    pub fn name(&self) -> &str {
        self.label
            .value
            .strip_prefix("//platform/")
            .unwrap_or(&self.label.value)
    }

    /// `platform/cloudflare_worker`: the platform's package path.
    pub fn package_path(&self) -> &str {
        self.label
            .value
            .strip_prefix("//")
            .unwrap_or(&self.label.value)
    }
}

impl Output {
    /// The default output, `node`.
    pub fn js(span: Span) -> Output {
        Output {
            target: OutputTarget::Js,
            artifact_name: None,
            entry: None,
            custom: None,
            span,
        }
    }

    /// An output for a platform chosen at run time, as `buri test` does. A
    /// native one builds the host's variant.
    pub fn for_platform(platform: Platform, span: Span) -> Output {
        let target = match platform {
            Platform::Js => OutputTarget::Js,
            Platform::Linux => OutputTarget::Native {
                platform: NativePlatform::Linux,
                arch: None,
            },
            Platform::Macos => OutputTarget::Native {
                platform: NativePlatform::Macos,
                arch: None,
            },
            Platform::Web => OutputTarget::Web,
        };
        Output {
            target,
            artifact_name: None,
            entry: None,
            custom: None,
            span,
        }
    }

    pub fn platform(&self) -> Platform {
        match &self.target {
            OutputTarget::Native { platform, .. } => platform.platform(),
            OutputTarget::Js => Platform::Js,
            OutputTarget::Web => Platform::Web,
        }
    }

    /// The platform as `--explain` and a message name it: `native`, `node`,
    /// `web`, or a repository platform's label.
    pub fn platform_label(&self) -> String {
        match &self.custom {
            Some(custom) => custom.label.value.clone(),
            None => self.platform().slug().to_string(),
        }
    }

    /// What this output is built for, as a library's and a tag's lists see it.
    pub fn output_platform(&self) -> OutputPlatform {
        match &self.custom {
            Some(custom) => OutputPlatform::Repository {
                platform: custom.platform.clone(),
                backend: custom.backend,
            },
            None => OutputPlatform::Bundled(self.platform()),
        }
    }

    /// The platform's entry this output fills: `main`, or a repository
    /// platform's own, such as a worker's `fetch`.
    pub fn entry_point(&self) -> &str {
        match &self.custom {
            Some(custom) => &custom.point,
            None => "main",
        }
    }

    /// All `(handler_name, binary_fn_name)` pairs this output compiles into
    /// `$buri$program`. For a single-handler entry, this is `[(entry_point, entry_name)]`.
    pub fn handler_pairs(&self) -> Vec<(String, String)> {
        if let Some(custom) = &self.custom {
            if let Some(handlers) = &custom.handlers {
                return (**handlers).clone();
            }
        }
        vec![(
            self.entry_point().to_string(),
            self.entry_name().to_string(),
        )]
    }

    /// The function this output enters through.
    pub fn entry_name(&self) -> &str {
        self.entry
            .as_ref()
            .map_or(self.entry_point(), |e| e.value.as_str())
    }

    pub fn arch(&self) -> Option<Arch> {
        match &self.target {
            OutputTarget::Native { arch, .. } => arch.as_ref().map(|a| a.value),
            OutputTarget::Js | OutputTarget::Web => None,
        }
    }

    /// `linux-arm64`: a native output's variant, the host's architecture when
    /// the output named none.
    pub fn variant(&self) -> Option<String> {
        let os = self.platform().os()?;
        let arch = self.arch().or_else(host_arch)?;
        Some(format!("{os}-{}", arch.slug()))
    }

    /// `native/linux-arm64`, `node`, `web`: the directory under `.buri/out/`.
    /// A repository platform's is `platform/<name>`, with its variant below
    /// that where the output names one.
    pub fn dir(&self) -> String {
        if let Some(custom) = &self.custom {
            return match &custom.variant {
                Some(v) => format!("platform/{}/{}", custom.name(), v.value),
                None => format!("platform/{}", custom.name()),
            };
        }
        match self.variant() {
            Some(v) => format!("native/{v}"),
            None => self.platform().slug().to_string(),
        }
    }

    /// Whether `--output=<selector>` selects this output: its directory, or
    /// its platform's name for every output of that platform.
    pub fn matches_selector(&self, selector: &str) -> bool {
        if let Some(custom) = &self.custom {
            return self.dir() == selector || custom.label.value == selector;
        }
        self.dir() == selector || self.platform().slug() == selector
    }
}

#[derive(Clone, Debug, Default)]
pub struct TestSuite {
    pub sources: Vec<Spanned<String>>,
    pub dependencies: Vec<Spanned<String>>,
    /// The limit, and where the field that sets it is written.
    pub timeout_seconds: Option<Spanned<u32>>,
    /// The backends to run the suite on, one run each. Empty is one run,
    /// natively.
    pub backends: Vec<Spanned<Backend>>,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct TestingSurface {
    pub sources: Vec<Spanned<String>>,
    pub dependencies: Vec<Spanned<String>>,
    pub span: Span,
}

/// One `generators` entry: a program the build runs, and the files it is
/// handed.
///
/// The tool is a string rather than a resolved target because a label naming
/// nothing is a diagnostic the build graph gets to report, in the same place
/// and the same way a `dependencies` entry naming nothing is.
#[derive(Clone, Debug)]
pub struct Generator {
    /// A `//label` naming a binary in this repository, or the name of a
    /// generator the toolchain ships.
    pub tool: Spanned<String>,
    /// Package-relative paths, no globs.
    pub inputs: Vec<Spanned<String>>,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct Library {
    pub sources: Vec<Spanned<String>>,
    /// The generators this rule runs. Every module one hands back belongs to
    /// this rule exactly as a `.buri` source does.
    pub generators: Vec<Generator>,
    pub dependencies: Vec<Spanned<String>>,
    pub tags: Vec<Spanned<String>>,
    /// `backends` and `platforms`: where the library may be built. Nothing
    /// written is everywhere.
    pub admits: Admitted,
    /// Parsed here rather than at every consumer: an entry that is not a
    /// visibility is a diagnostic, in the same place and the same way a bad
    /// `platforms` entry is, instead of an unparseable string that silently
    /// makes the library visible to nobody.
    pub visibility: Vec<Spanned<crate::build::workspace::Visibility>>,
    /// The rule's suite, present exactly when the build file writes a `test`
    /// block. An absent block and an empty one are different claims, and the
    /// `empty-test-suite` lint exists to tell them apart.
    pub test: Option<TestSuite>,
    pub testing: Option<TestingSurface>,
    pub proofs: Option<ProofSuite>,
    /// The `library` keyword.
    pub keyword: Span,
}

#[derive(Clone, Debug, Default)]
pub struct ProofSuite {
    pub sources: Vec<Spanned<String>>,
    pub guarantees: Vec<Spanned<String>>,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct Binary {
    pub sources: Vec<Spanned<String>>,
    /// Exactly the same meaning as on a library.
    pub generators: Vec<Generator>,
    pub dependencies: Vec<Spanned<String>>,
    pub tags: Vec<Spanned<String>>,
    pub outputs: Vec<Output>,
    /// The outputs of a repository's own platforms, which loading the
    /// repository turns into `outputs`. Empty once it has.
    pub written: Vec<WrittenOutput>,
    pub test: Option<TestSuite>,
    /// The `binary` keyword.
    pub span: Span,
}

/// A program the build runs on a language's files, rooted at `tool.buri`.
///
/// Each of `check`, `format` and `generate` is the span of the block declaring
/// the entry point of that name, or `None` where the rule has no such block.
/// `tool.buri` exports exactly the functions its blocks name.
#[derive(Clone, Debug, Default)]
pub struct Tool {
    pub sources: Vec<Spanned<String>>,
    pub dependencies: Vec<Spanned<String>>,
    pub test: Option<TestSuite>,
    pub check: Option<Span>,
    pub format: Option<Span>,
    pub generate: Option<Span>,
    /// The contracts `check` and `generate` declare. Empty means text.
    pub check_accepts: Vec<Accepts>,
    pub generate_accepts: Vec<Accepts>,
    pub span: Span,
}

/// One `accepts` entry: inputs in `language` reach the entry point typed, as
/// the root type `language`'s `generate` makes of `type_schema`.
#[derive(Clone, Debug)]
pub struct Accepts {
    pub language: Spanned<String>,
    /// Opaque to the build; the language's tools read it.
    pub type_schema: Spanned<String>,
    pub span: Span,
}

impl Tool {
    /// The block declaring the entry point `name`, if the rule has one.
    pub fn block(&self, name: &str) -> Option<Span> {
        match name {
            "check" => self.check,
            "format" => self.format,
            "generate" => self.generate,
            _ => None,
        }
    }

    /// The contracts the entry point `name` declares.
    pub fn accepts(&self, name: &str) -> &[Accepts] {
        match name {
            "check" => &self.check_accepts,
            "generate" => &self.generate_accepts,
            _ => &[],
        }
    }

    /// Every contract, over both entry points.
    pub fn contracts(&self) -> impl Iterator<Item = &Accepts> {
        self.check_accepts
            .iter()
            .chain(self.generate_accepts.iter())
    }
}

/// A `platform` rule: the entries a platform offers, and how an output of it
/// may be built.
#[derive(Clone, Debug, Default)]
pub struct PlatformRule {
    pub sources: Vec<Spanned<String>>,
    pub dependencies: Vec<Spanned<String>>,
    pub entries: Vec<PlatformEntry>,
    pub assets: Vec<Spanned<String>>,
    pub span: Span,
}

impl PlatformRule {
    /// The variants an output picks between: every one its entries declare,
    /// once each. Empty when there are none.
    pub fn variants(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for v in self.entries.iter().flat_map(|e| &e.variants) {
            if !out.contains(&v.value.as_str()) {
                out.push(v.value.as_str());
            }
        }
        out
    }

    /// Whether an output must name a variant: some entry requires one.
    pub fn variant_required(&self) -> bool {
        self.entries.iter().any(|e| e.variant_required)
    }

    /// The names of the platform's entries.
    pub fn entry_names(&self) -> Vec<&str> {
        let mut out = Vec::with_capacity(self.entries.len());
        for e in &self.entries {
            if let Some(handlers) = &e.handlers {
                for h in handlers.iter() {
                    out.push(h.value.as_str());
                }
            } else {
                out.push(e.name.value.as_str());
            }
        }
        out
    }
}

/// Holds an output's `variant` to its platform, `platform` being its name as
/// written. A bundled platform's outputs and a repository platform's go
/// through this one check, so both get the same diagnostics.
pub fn check_variant(
    platform: &str,
    variants: &[&str],
    required: bool,
    variant: Option<&Spanned<String>>,
    output: Span,
) -> Option<Diagnostic> {
    match variant {
        None if required => Some(
            Diagnostic::templated("missing-platform-variant", output)
                .with_bind("platform", platform)
                .with_bind("variants", variants.join(", "))
                .with_bind("example", variants.first().copied().unwrap_or_default()),
        ),
        Some(v) if !variants.contains(&v.value.as_str()) => {
            let (available, fix) = match variants.first() {
                None => (
                    format!("`{platform}` has no variants"),
                    "remove `variant`".to_string(),
                ),
                Some(first) => (
                    format!("available: {}", variants.join(", ")),
                    format!("write `variant: \"{first}\"`"),
                ),
            };
            let mut d = Diagnostic::templated("unknown-platform-variant", v.span)
                .with_bind("variant", v.value.clone())
                .with_bind("platform", platform)
                .with_bind("available", available)
                .with_bind("fix", fix);
            if let Some(n) = nearest(&v.value, variants) {
                d = d.with_fix(format!("did you mean `\"{n}\"`?"));
            }
            Some(d)
        }
        _ => None,
    }
}

/// Holds an output's `artifact_name` to its platform: a platform with assets
/// names each artifact after its entry, because the assets load it by that
/// name, as `web`'s `index.html` loads `/main.mjs`.
pub fn check_artifact_name(
    platform: &str,
    rule: &PlatformRule,
    name: &Spanned<String>,
) -> Option<Diagnostic> {
    (!rule.assets.is_empty()).then(|| {
        Diagnostic::templated("misplaced-artifact-name", name.span).with_bind("platform", platform)
    })
}

/// Holds an output's `variant` to each of its platform's entries: an entry
/// that declares variants builds only those, and one that declares none
/// takes no variant. The first entry that refuses it is the diagnostic.
pub fn check_entry_variants(
    platform: &str,
    rule: &PlatformRule,
    variant: Option<&Spanned<String>>,
) -> Option<Diagnostic> {
    let v = variant?;
    let refusing = rule
        .entries
        .iter()
        .find(|e| !e.variants.iter().any(|known| known.value == v.value))?;
    let (available, fix) = match refusing.variants.first() {
        None => (
            format!("its entry `{}` has no variants", refusing.name.value),
            String::from("remove `variant`, or declare it on every entry"),
        ),
        Some(_) => {
            let names: Vec<&str> = refusing.variants.iter().map(|k| k.value.as_str()).collect();
            (
                format!(
                    "its entry `{}` declares: {}",
                    refusing.name.value,
                    names.join(", ")
                ),
                format!(
                    "name a variant every entry declares, or add `{}` to `{}`'s",
                    v.value, refusing.name.value
                ),
            )
        }
    };
    Some(
        Diagnostic::templated("unknown-platform-variant", v.span)
            .with_bind("variant", v.value.clone())
            .with_bind("platform", platform)
            .with_bind("available", available)
            .with_bind("fix", fix),
    )
}

/// One `entries` item as written: the platform's entry, and the function
/// filling it.
pub type WrittenEntry = (Spanned<String>, Spanned<String>);

/// Holds an output's `entries` items to its platform's entry `names`: each
/// names one of them, at most once, and is filled by something that could be
/// a function. Returns the items that pass, and a diagnostic for each that
/// doesn't. Shared by bundled and repository platforms, like
/// [`check_variant`].
pub fn check_entries(
    platform: &str,
    names: &[&str],
    items: &[WrittenEntry],
) -> (Vec<WrittenEntry>, Vec<Diagnostic>) {
    let mut passed: Vec<WrittenEntry> = Vec::new();
    let mut errors = Vec::new();
    let mut filled: Vec<&str> = Vec::new();
    for (name, function) in items {
        if !names.contains(&name.value.as_str()) {
            let mut d = Diagnostic::templated("unknown-entry", name.span)
                .with_bind("entry", name.value.clone())
                .with_bind("platform", platform)
                .with_bind("entries", {
                    let all: Vec<String> = names.iter().map(|n| n.to_string()).collect();
                    crate::diagnostics::names(&all)
                });
            if let Some(n) = nearest(&name.value, names) {
                d = d.with_fix(format!("did you mean `\"{n}\"`?"));
            }
            errors.push(d);
            continue;
        }
        if filled.contains(&name.value.as_str()) {
            errors.push(
                Diagnostic::templated("duplicate-entry", name.span)
                    .with_bind("entry", name.value.clone()),
            );
            continue;
        }
        filled.push(&name.value);
        // An entry names an exported function, so it has to look like one.
        // The compiler reports a name that is spelled right and does not
        // exist; a name that could not be a function at all is this check's
        // own refusal.
        let s = &function.value;
        let ok = !s.is_empty()
            && s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            errors.push(
                Diagnostic::templated("invalid-entry-function", function.span)
                    .with_bind("function", s.clone()),
            );
            continue;
        }
        passed.push((name.clone(), function.clone()));
    }
    (passed, errors)
}

/// One `entry` block of a platform rule.
#[derive(Clone, Debug)]
pub struct PlatformEntry {
    pub name: Spanned<String>,
    pub backend: Spanned<Backend>,
    pub js: Option<Spanned<String>>,
    /// Optional list of handler names exported by a single JS entry
    /// (e.g. `handlers: ["fetch", "scheduled"]`). `None` means `[name]`.
    pub handlers: Option<Box<Vec<Spanned<String>>>>,
    /// The names an output picks between with `variant`.
    pub variants: Vec<Spanned<String>>,
    /// Whether an output must pick one of `variants`.
    pub variant_required: bool,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct BuildFile {
    /// At most one rule of each kind, library first, then binary, then tool.
    /// A target is one of these, and holds its place in the list.
    rules: Vec<Rule>,
    pub platform: Option<PlatformRule>,
}

/// A rule a package declares, with what it declares.
#[derive(Clone, Debug)]
pub enum Rule {
    Library(Library),
    Binary(Binary),
    Tool(Tool),
}

impl Rule {
    /// The rule's suite, where the build file writes a `test` block.
    pub fn test(&self) -> Option<&TestSuite> {
        match self {
            Rule::Library(l) => l.test.as_ref(),
            Rule::Binary(b) => b.test.as_ref(),
            Rule::Tool(t) => t.test.as_ref(),
        }
    }

    /// Where the rule is written: its keyword, or a tool's block.
    pub fn keyword(&self) -> Span {
        match self {
            Rule::Library(l) => l.keyword,
            Rule::Binary(b) => b.span,
            Rule::Tool(t) => t.span,
        }
    }
}

impl BuildFile {
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn library(&self) -> Option<&Library> {
        self.rules.iter().find_map(|r| match r {
            Rule::Library(l) => Some(l),
            _ => None,
        })
    }

    pub fn binary(&self) -> Option<&Binary> {
        self.rules.iter().find_map(|r| match r {
            Rule::Binary(b) => Some(b),
            _ => None,
        })
    }

    pub fn binary_mut(&mut self) -> Option<&mut Binary> {
        self.rules.iter_mut().find_map(|r| match r {
            Rule::Binary(b) => Some(b),
            _ => None,
        })
    }

    pub fn tool(&self) -> Option<&Tool> {
        self.rules.iter().find_map(|r| match r {
            Rule::Tool(t) => Some(t),
            _ => None,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Tag {
    pub name: Spanned<String>,
    pub doc: String,
    pub forbids_tags: Vec<Spanned<String>>,
    pub forbids: Admitted,
    pub requires: Admitted,
    pub span: Span,
}

impl Tag {
    /// Whether code carrying this tag may be built for `platform`: admitted by
    /// `requires` (or nothing is required), and named by nothing in `forbids`.
    pub fn admits(&self, platform: &OutputPlatform) -> bool {
        self.requires.admits(platform) && !self.forbids(platform)
    }

    pub fn forbids(&self, platform: &OutputPlatform) -> bool {
        self.forbids.naming(platform).is_some()
    }
}

/// How hard the lint catalogue is run for this repository.
///
/// Both booleans false and every rule enabled is the whole of the default, and
/// is exactly what a `REPO.buri` with no `lint` block means — so this is a
/// value rather than an option, and no site has to ask whether the block was
/// written.
#[derive(Clone, Debug, Default)]
pub struct LintConfig {
    /// `buri build` and `buri test` run the catalogue too.
    pub check_during_build: bool,
    /// A finding fails whichever command reported it.
    pub fail_on_finding: bool,
    /// Which of the catalogue's rules this repository listens to.
    pub rules: LintRules,
}

/// What a rule the `rules` block does not name is.
///
/// An enum rather than a bool because it is read at a distance from the
/// overrides beneath it: `default: DISABLED` turns the block into an allow
/// list, and a reader scanning past `default: false` would have to work out
/// what a false *default* meant before knowing which way round the file was.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RuleDefault {
    #[default]
    Enabled,
    Disabled,
}

impl RuleDefault {
    fn parse(s: &str) -> Option<RuleDefault> {
        Some(match s {
            // The proto zero value. An unset enum field is the documented
            // default, which is the same thing `ENABLED` says out loud.
            "ENABLED" | "RULE_DEFAULT_UNSPECIFIED" => RuleDefault::Enabled,
            "DISABLED" => RuleDefault::Disabled,
            _ => return None,
        })
    }

    const NAMES: &'static [&'static str] = &["ENABLED", "DISABLED", "RULE_DEFAULT_UNSPECIFIED"];
}

/// `lint { rules { … } }`: which of the catalogue's rules this repository is
/// asking to be told about.
///
/// One rule of arithmetic, and everything about the block follows from it:
/// **`enabled(rule) = override.unwrap_or(default)`**. So an absent block is an
/// absent override over the `ENABLED` default and changes nothing, and
/// `default: DISABLED` with a handful of rules written `true` is an allow list
/// without needing a second spelling for one.
#[derive(Clone, Debug, Default)]
pub struct LintRules {
    /// What a rule the block does not name is.
    pub default: RuleDefault,
    /// The rules the block does name, keyed by **code** rather than by the
    /// field name that carried it: a code is what a finding prints and what
    /// every other part of the toolchain calls a rule, and the underscored
    /// spelling exists only because a textproto field name cannot hold a
    /// hyphen.
    pub overrides: std::collections::BTreeMap<&'static str, bool>,
}

impl LintRules {
    /// Whether this repository listens to a rule. The one rule of arithmetic,
    /// and the only way any part of the toolchain asks the question. A rule
    /// that is off by default runs only when the block names it.
    pub fn enabled(&self, code: &str) -> bool {
        match self.overrides.get(code) {
            Some(written) => *written,
            None => {
                self.default == RuleDefault::Enabled
                    && crate::documentation::lints::on_by_default(code)
            }
        }
    }

    /// Every code this repository has turned off, in catalogue order.
    ///
    /// Over the catalogue rather than over the overrides, because
    /// `default: DISABLED` turns off the rules nobody wrote down. A rule that
    /// is off by default and not named is left out: nothing turned it off.
    pub fn disabled(&self) -> Vec<&'static str> {
        crate::documentation::lints::LINTS
            .iter()
            .map(|l| l.code)
            .filter(|code| crate::documentation::lints::on_by_default(code) && !self.enabled(code))
            .collect()
    }

    /// Whether no rule that is on by default was turned off, which is what a
    /// `REPO.buri` with no `rules` block says and what an empty one says too.
    ///
    /// Asked of the answer rather than of the fields: a block that writes
    /// `default: DISABLED` and then turns every rule back on has said nothing,
    /// and a reader of a report should not be told about a block that changed
    /// its mind.
    pub fn nothing_turned_off(&self) -> bool {
        self.disabled().is_empty()
    }
}

#[derive(Clone, Debug, Default)]
pub struct RepoConfig {
    pub tags: Vec<Tag>,
    pub lint: LintConfig,
    /// The built-in languages, with the extensions `language` blocks added.
    pub languages: crate::languages::Languages,
    /// Optional build cache directory from `REPO.buri`.
    pub cache_directory: Option<String>,
}

impl RepoConfig {
    pub fn tag(&self, name: &str) -> Option<&Tag> {
        self.tags.iter().find(|t| t.name.value == name)
    }
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

struct Reader {
    errors: Vec<Diagnostic>,
}

impl Reader {
    /// A diagnostic whose wording lives on its page. What follows is
    /// `.bind(…)` for each `{placeholder}` the page names.
    fn templated(&mut self, code: &str, span: Span) -> &mut Diagnostic {
        buri_syntax::parsing::pushed(&mut self.errors, Diagnostic::templated(code, span))
    }

    /// The common shape: a field holds one kind of value and was given
    /// another.
    fn wrong_kind(&mut self, span: Span, name: &str, want: &str, found: &str) {
        self.templated("build-field-mismatch", span)
            .bind("field", name)
            .bind("expected", want)
            .bind("found", found)
            .mismatch(want.to_string(), found.to_string());
    }

    /// Rejects any field the schema does not declare, naming the nearest
    /// known field when there is one.
    ///
    /// `skip` is passed over here and answered where the block is read.
    fn check_known(&mut self, message: &Message, known: &[&str], skip: &[&str], what: &str) {
        for f in &message.fields {
            if skip.contains(&f.name.as_str()) {
                continue;
            }
            if !known.contains(&f.name.as_str()) {
                let near = nearest(&f.name, known);
                let d = self
                    .templated("build-unknown-field", f.name_span)
                    .bind("field", f.name.clone())
                    .bind("block", what)
                    .bind(
                        "known_fields",
                        if known.is_empty() {
                            "nothing".to_string()
                        } else {
                            known.join(", ")
                        },
                    );
                // A near miss replaces the page's fix: the two sentences share
                // no phrase, and it is one rule with one message.
                if let Some(near) = near {
                    d.fix(format!("did you mean `{near}`?"));
                }
            }
        }
    }

    fn buri_sources(&mut self, message: &Message) -> Vec<Spanned<String>> {
        let out = self.strings(message, "sources");
        for entry in &out {
            if !entry.value.ends_with(".buri") {
                self.wrong_kind(
                    entry.span,
                    "sources",
                    "a `.buri` file",
                    &format!("`{}`", entry.value),
                );
            }
        }
        out
    }

    fn strings(&mut self, message: &Message, name: &str) -> Vec<Spanned<String>> {
        let mut out = Vec::new();
        for f in message.all(name) {
            match &f.value {
                Value::List(items, ..) => {
                    for item in items {
                        match item {
                            Value::Str(s, sp) => out.push(Spanned::new(s.clone(), *sp)),
                            other => {
                                let kind = other.kind().to_string();
                                self.wrong_kind(other.span(), name, "strings", &kind)
                            }
                        }
                    }
                }
                Value::Str(s, sp) => out.push(Spanned::new(s.clone(), *sp)),
                other => {
                    let kind = other.kind().to_string();
                    self.wrong_kind(other.span(), name, "a list of strings", &kind)
                }
            }
        }
        out
    }

    fn string(&mut self, message: &Message, name: &str) -> Option<String> {
        let f = message.get(name)?;
        match &f.value {
            Value::Str(s, _) => Some(s.clone()),
            other => {
                let kind = other.kind().to_string();
                self.wrong_kind(other.span(), name, "a string", &kind);
                None
            }
        }
    }

    /// The same, keeping where it was written. An `entry` names a function
    /// the compiler then reports about, so the span has to survive the read.
    fn spanned_string(&mut self, message: &Message, name: &str) -> Option<Spanned<String>> {
        let f = message.get(name)?;
        match &f.value {
            Value::Str(s, sp) => Some(Spanned::new(s.clone(), *sp)),
            other => {
                let kind = other.kind().to_string();
                self.wrong_kind(other.span(), name, "a string", &kind);
                None
            }
        }
    }

    fn u32_field(&mut self, message: &Message, name: &str) -> Option<u32> {
        let f = message.get(name)?;
        match &f.value {
            Value::Int(n, sp) if *n >= 0 && *n <= u32::MAX as i64 => Some(*n as u32),
            other => {
                let kind = other.kind().to_string();
                self.wrong_kind(other.span(), name, "a non-negative number", &kind);
                None
            }
        }
    }

    /// A bool, which textproto spells as a bare `true` or `false`.
    fn bool_field(&mut self, message: &Message, name: &str) -> Option<bool> {
        let f = message.get(name)?;
        match &f.value {
            Value::Ident(s, _) if s == "true" || s == "false" => Some(s == "true"),
            other => {
                let kind = other.kind().to_string();
                self.wrong_kind(other.span(), name, "`true` or `false`", &kind);
                None
            }
        }
    }

    /// `backends: [NATIVE, JS]`.
    fn backends(&mut self, message: &Message) -> Vec<Spanned<Backend>> {
        let mut out = Vec::new();
        for f in message.all("backends") {
            let items: Vec<&Value> = match &f.value {
                Value::List(items, ..) => items.iter().collect(),
                other => vec![other],
            };
            for item in items {
                match item {
                    Value::Ident(s, sp) => match Backend::parse(s) {
                        Some(b) => out.push(Spanned::new(b, *sp)),
                        None => {
                            let near = nearest(s, Backend::NAMES);
                            let d = self
                                .templated("build-unknown-word", *sp)
                                .bind("value", s.clone())
                                .bind("expected", "a backend")
                                .bind("expected_plural", "backends")
                                .bind("choices", "NATIVE and JS");
                            if let Some(n) = near {
                                d.fix(format!("did you mean `{n}`?"));
                            }
                        }
                    },
                    other => {
                        let kind = other.kind().to_string();
                        self.wrong_kind(other.span(), "backends", "backend names", &kind)
                    }
                }
            }
        }
        out
    }

    /// One bundled platform as a build file names it, by its name in a string.
    /// `None` once refused.
    fn platform_name(&mut self, value: &Value) -> Option<Spanned<PlatformName>> {
        match value {
            Value::Str(s, sp) => match PlatformName::bundled(s) {
                Some(p) => Some(Spanned::new(p, *sp)),
                None => {
                    let names: Vec<&str> = PlatformName::BUNDLED.iter().map(|p| p.name()).collect();
                    let d = self
                        .templated("unknown-platform", *sp)
                        .bind("platform", s.clone());
                    if let Some(n) = nearest(s, &names) {
                        d.fix(format!("did you mean `\"{n}\"`?"));
                    }
                    None
                }
            },
            Value::Ident(s, sp) => {
                self.templated("unknown-platform", *sp)
                    .bind("platform", s.clone());
                None
            }
            other => {
                let kind = other.kind().to_string();
                self.wrong_kind(other.span(), "platform", "a platform name", &kind);
                None
            }
        }
    }

    /// `platforms: ["native", "//platform/cloudflare_worker"]`: bundled names,
    /// and labels the workspace checks once every build file is read.
    fn platform_refs(&mut self, message: &Message) -> Vec<Spanned<PlatformRef>> {
        let mut out = Vec::new();
        for f in message.all("platforms") {
            let items: Vec<&Value> = match &f.value {
                Value::List(items, ..) => items.iter().collect(),
                other => vec![other],
            };
            for item in items {
                match item {
                    Value::Str(label, sp) if label.starts_with("//") => {
                        out.push(Spanned::new(PlatformRef::Repository(label.clone()), *sp));
                    }
                    _ => out.extend(
                        self.platform_name(item)
                            .map(|p| Spanned::new(PlatformRef::Bundled(p.value), p.span)),
                    ),
                }
            }
        }
        out
    }

    /// `duplicate-list-entry`: a list in a rule names each entry once.
    fn listed_once<'w>(&mut self, field: &str, words: impl IntoIterator<Item = (&'w str, Span)>) {
        let words: Vec<(&str, Span)> = words.into_iter().collect();
        for (i, (word, span)) in words.iter().enumerate() {
            if let Some((_, first)) = words.iter().take(i).find(|(w, _)| w == word) {
                self.templated("duplicate-list-entry", *span)
                    .bind("entry", *word)
                    .bind("field", field)
                    .secondary_span(*first, "first listed here");
            }
        }
    }

    /// A rule's `backends` and `platforms`, each entry named once.
    fn rule_admitted(&mut self, message: &Message) -> Admitted {
        let admitted = self.admitted(message);
        self.listed_once(
            "backends",
            admitted.backends.iter().map(|b| (b.value.proto(), b.span)),
        );
        self.listed_once(
            "platforms",
            admitted.platforms.iter().map(|p| (p.value.name(), p.span)),
        );
        admitted
    }

    /// A rule's list of strings, each entry named once.
    fn strings_once(&mut self, message: &Message, name: &str) -> Vec<Spanned<String>> {
        let out = self.strings(message, name);
        self.listed_once(name, out.iter().map(|s| (s.value.as_str(), s.span)));
        out
    }

    fn admitted(&mut self, message: &Message) -> Admitted {
        Admitted {
            backends: self.backends(message),
            platforms: self.platform_refs(message),
        }
    }

    /// A tag's two lists: each names a backend or a platform once, and none is
    /// both required and forbidden.
    fn tag_platforms(&mut self, tag: &str, requires: &Admitted, forbids: &Admitted) {
        fn words(a: &Admitted) -> Vec<(&str, Span)> {
            a.backends
                .iter()
                .map(|b| (b.value.proto(), b.span))
                .chain(a.platforms.iter().map(|p| (p.value.name(), p.span)))
                .collect()
        }
        let (requires, forbids) = (words(requires), words(forbids));
        for (list, field) in [(&requires, "requires"), (&forbids, "forbids")] {
            for (i, (word, span)) in list.iter().enumerate() {
                if let Some((_, first)) = list.iter().take(i).find(|(w, _)| w == word) {
                    self.templated("tag-duplicate-platform", *span)
                        .bind("platform", *word)
                        .bind("field", field)
                        .secondary_span(*first, "first listed here");
                }
            }
        }
        for (word, span) in &forbids {
            if let Some((_, r)) = requires.iter().find(|(w, _)| w == word) {
                self.templated("tag-platform-conflict", *span)
                    .bind("tag", tag)
                    .bind("platform", *word)
                    .secondary_span(*r, "required here");
            }
        }
    }

    /// `visibility`, parsed. The shape mirrors `platforms`: a bad entry is
    /// reported where it is written and dropped, rather than carried forward as
    /// a string.
    fn visibility(
        &mut self,
        message: &Message,
    ) -> Vec<Spanned<crate::build::workspace::Visibility>> {
        let mut out = Vec::new();
        for entry in self.strings(message, "visibility") {
            match crate::build::workspace::Visibility::parse(&entry.value) {
                Ok(v) => out.push(Spanned::new(v, entry.span)),
                // The sentence is the parser's: it names which of the five
                // forms the entry came closest to.
                Err(why) => {
                    self.templated("unknown-visibility", entry.span)
                        .bind("problem", why);
                }
            }
        }
        out
    }

    /// A `rules` block: the `default` every override is read against, and one
    /// bool per lint code.
    ///
    /// The field set is `documentation::lints`' own — see
    /// [`crate::documentation::lints::rule_fields`] — so a code added to the
    /// catalogue is nameable here on the same commit, and a name the catalogue
    /// does not have is the `build-unknown-field` any other undeclared field gets,
    /// with the nearest rule offered as the fix.
    fn lint_rules(&mut self, message: &Message) -> LintRules {
        use crate::documentation::lints;
        self.check_known(
            message,
            textproto::schema_order("rules"),
            &[],
            "a `rules` block",
        );
        let mut rules = LintRules::default();
        if let Some(f) = message.get("default") {
            match &f.value {
                Value::Ident(s, sp) => match RuleDefault::parse(s) {
                    Some(d) => rules.default = d,
                    None => {
                        let near = nearest(s, RuleDefault::NAMES);
                        let d = self
                            .templated("build-unknown-word", *sp)
                            .bind("value", s.clone())
                            .bind("expected", "a rule default")
                            .bind("expected_plural", "rule defaults")
                            .bind("choices", "ENABLED and DISABLED");
                        if let Some(n) = near {
                            d.fix(format!("did you mean `{n}`?"));
                        }
                    }
                },
                other => {
                    self.templated("build-quoted-word", other.span())
                        .bind("field", "default")
                        .bind("expected", "a rule default")
                        .bind("choices", "ENABLED or DISABLED");
                }
            }
        }
        for l in lints::LINTS {
            let field = lints::rule_field(l.code);
            if let Some(written) = self.bool_field(message, &field) {
                rules.overrides.insert(l.code, written);
            }
        }
        rules
    }

    /// The `language` blocks, over the built-in languages.
    ///
    /// A block may add extensions to a built-in language and do nothing else:
    /// replacing a built-in's check would make one `.json` mean different
    /// things in different repositories. A block naming any other language
    /// declares it, once, with the `tool` rules that check, format and
    /// generate from it; whether each names a tool with that entry point is
    /// the graph's question, asked once every build file is read.
    fn languages(&mut self, document: &Document) -> crate::languages::Languages {
        use crate::languages::{Kind, Language, Tools};
        let mut languages = crate::languages::Languages::default();
        let mut declared: Vec<(String, Span)> = Vec::new();
        for f in document.all("language") {
            let Value::Message(m, span) = &f.value else {
                let kind = f.value.kind().to_string();
                self.wrong_kind(f.value.span(), "language", "a block", &kind);
                continue;
            };
            self.check_known(
                m,
                textproto::schema_order("language"),
                &[],
                "a `language` block",
            );
            let Some(name) = self.spanned_string(m, "name") else {
                if m.get("name").is_none() {
                    self.templated("language-missing-name", *span);
                }
                continue;
            };
            let built_in = languages
                .named(&name.value)
                .is_some_and(crate::languages::Language::is_built_in);
            if built_in {
                for tool in ["check", "format", "generate"] {
                    if let Some(field) = m.get(tool) {
                        self.templated("built-in-language-tool", field.name_span)
                            .bind("field", tool)
                            .bind("language", name.value.clone());
                    }
                }
            } else {
                if let Some((_, first)) = declared.iter().find(|(n, _)| *n == name.value) {
                    self.templated("duplicate-language", name.span)
                        .bind("language", name.value.clone())
                        .secondary_span(*first, "declared here");
                    continue;
                }
                declared.push((name.value.clone(), name.span));
                let mut tool = |field: &str| self.spanned_string(m, field);
                let tools = Tools {
                    check: tool("check"),
                    format: tool("format"),
                    generate: tool("generate"),
                };
                languages.all.push(Language {
                    name: name.value.clone(),
                    extensions: Vec::new(),
                    kind: Kind::Custom(tools),
                });
            }
            for extension in self.strings(m, "extensions") {
                let e = &extension.value;
                let valid = e.len() > 1
                    && e.starts_with('.')
                    && !e.contains('/')
                    && !e.contains(char::is_whitespace);
                if !valid {
                    self.templated("invalid-extension", extension.span)
                        .bind("extension", e.clone());
                    continue;
                }
                let owner = languages.all.iter().find_map(|l| {
                    l.extensions
                        .iter()
                        .find(|x| x.value == *e)
                        .map(|x| (l.name.clone(), x.span))
                });
                if let Some((owner, first)) = owner {
                    let d = self
                        .templated("duplicate-extension", extension.span)
                        .bind("extension", e.clone())
                        .bind("language", owner);
                    if first != Span::NONE {
                        d.secondary_span(first, "claimed here");
                    }
                    continue;
                }
                // The one language of that name: a built-in one, or the one
                // declared above.
                for language in languages.all.iter_mut().filter(|l| l.name == name.value) {
                    language.extensions.push(extension.clone());
                }
            }
        }
        languages
    }

    /// A block's `accepts`, a list of `{ language, type_schema }`. An entry
    /// missing either is refused and dropped.
    fn accepts(&mut self, message: &Message) -> Vec<Accepts> {
        let mut out = Vec::new();
        for f in message.all("accepts") {
            let items: Vec<&Value> = match &f.value {
                Value::List(items, ..) => items.iter().collect(),
                other => vec![other],
            };
            for item in items {
                let Value::Message(m, span) = item else {
                    let kind = item.kind().to_string();
                    self.wrong_kind(item.span(), "accepts", "a block", &kind);
                    continue;
                };
                self.check_known(
                    m,
                    textproto::schema_order("accepts"),
                    &[],
                    "an `accepts` entry",
                );
                let language = self.spanned_string(m, "language");
                let type_schema = self.spanned_string(m, "type_schema");
                let (Some(language), Some(type_schema)) = (language, type_schema) else {
                    for field in ["language", "type_schema"] {
                        if m.get(field).is_none() {
                            self.templated("accepts-missing-field", *span)
                                .bind("field", field);
                        }
                    }
                    continue;
                };
                out.push(Accepts {
                    language,
                    type_schema,
                    span: *span,
                });
            }
        }
        out
    }

    fn sub_message<'a>(&mut self, message: &'a Message, name: &str) -> Option<(&'a Message, Span)> {
        let f = message.get(name)?;
        match &f.value {
            Value::Message(m, sp) => Some((m, *sp)),
            other => {
                let kind = other.kind().to_string();
                self.wrong_kind(other.span(), name, "a block", &kind);
                None
            }
        }
    }

    fn test_suite(&mut self, parent: &Message) -> Option<TestSuite> {
        let (m, span) = self.sub_message(parent, "test")?;
        self.check_known(m, textproto::schema_order("test"), &[], "a `test` block");
        Some(TestSuite {
            sources: self.buri_sources(m),
            dependencies: self.strings(m, "dependencies"),
            timeout_seconds: (self.u32_field(m, "timeout_seconds"))
                .zip(m.get("timeout_seconds"))
                .map(|(value, f)| Spanned {
                    value,
                    span: f.span,
                }),
            backends: {
                let backends = self.backends(m);
                self.listed_once(
                    "backends",
                    backends.iter().map(|b| (b.value.proto(), b.span)),
                );
                backends
            },
            span,
        })
    }

    fn proof_suite(&mut self, parent: &Message) -> Option<ProofSuite> {
        let (m, span) = self.sub_message(parent, "proofs")?;
        self.check_known(
            m,
            textproto::schema_order("proofs"),
            &[],
            "a `proofs` block",
        );
        Some(ProofSuite {
            sources: self.strings(m, "sources"),
            guarantees: self.strings(m, "guarantees"),
            span,
        })
    }

    fn testing_surface(&mut self, parent: &Message) -> Option<TestingSurface> {
        let (m, span) = self.sub_message(parent, "testing")?;
        self.check_known(
            m,
            textproto::schema_order("testing"),
            &[],
            "a `testing` block",
        );
        Some(TestingSurface {
            sources: self.buri_sources(m),
            dependencies: self.strings(m, "dependencies"),
            span,
        })
    }

    /// `generators`, parsed. A repeated message field, written either as a
    /// list of blocks or as repeated blocks — the same two spellings
    /// [`Reader::outputs`] takes, and read the same way.
    fn generators(&mut self, message: &Message) -> Vec<Generator> {
        let mut out = Vec::new();
        for f in message.all("generators") {
            let items: Vec<&Value> = match &f.value {
                Value::List(items, ..) => items.iter().collect(),
                other => vec![other],
            };
            for item in items {
                let Value::Message(m, span) = item else {
                    let kind = item.kind().to_string();
                    self.wrong_kind(item.span(), "generators", "a block", &kind);
                    continue;
                };
                self.check_known(m, textproto::schema_order("generators"), &[], "a generator");
                let inputs = self.strings(m, "inputs");
                // A generator *is* its tool, so an entry without one is
                // rejected and dropped rather than carried forward for the
                // build to guess about — the same rule an `outputs` entry with
                // no platform is held to.
                let tool = match m.get("tool") {
                    Some(field) => match &field.value {
                        Value::Str(s, sp) => Spanned::new(s.clone(), *sp),
                        other => {
                            let kind = other.kind().to_string();
                            self.wrong_kind(other.span(), "tool", "a string", &kind);
                            continue;
                        }
                    },
                    None => {
                        self.templated("generator-missing-tool", *span);
                        continue;
                    }
                };
                out.push(Generator {
                    tool,
                    inputs,
                    span: *span,
                });
            }
        }
        out
    }

    /// The outputs as read, and the repository platforms' as written.
    fn outputs(&mut self, message: &Message) -> (Vec<Output>, Vec<WrittenOutput>) {
        let mut out = Vec::new();
        let mut written = Vec::new();
        for f in message.all("outputs") {
            let items: Vec<&Value> = match &f.value {
                Value::List(items, ..) => items.iter().collect(),
                other => vec![other],
            };
            for item in items {
                let Value::Message(m, span) = item else {
                    let kind = item.kind().to_string();
                    self.wrong_kind(item.span(), "outputs", "a block", &kind);
                    continue;
                };
                if let Some(output) = self.output(m, *span, out.len(), &mut written) {
                    out.push(output);
                }
            }
        }
        (out, written)
    }

    /// One `outputs` entry, or `None` once refused or put in `written`.
    fn output(
        &mut self,
        m: &Message,
        span: Span,
        at: usize,
        written: &mut Vec<WrittenOutput>,
    ) -> Option<Output> {
        self.check_known(m, textproto::schema_order("outputs"), &[], "an output");
        let artifact_name = self.spanned_string(m, "artifact_name");
        let variant = self.spanned_string(m, "variant");
        // A platform is what an output *is*, so an entry without one is
        // rejected and dropped rather than carried forward for each consumer
        // to guess about.
        let Some(field) = m.get("platform") else {
            self.templated("output-missing-platform", span);
            return None;
        };
        // A repository's own platform. Its rule is in another build file, so
        // what was written is kept and checked once every build file is read.
        if let Value::Str(label, label_span) = &field.value {
            if label.starts_with("//") {
                let entries = self.entry_items(m, &[]);
                written.push(WrittenOutput {
                    at,
                    label: Spanned::new(label.clone(), *label_span),
                    variant,
                    entries,
                    artifact_name,
                    span,
                });
                return None;
            }
        }
        let platform = self.platform_name(&field.value)?;
        let entry_names = platform.value.entries();

        let variants = platform.value.variants();
        let required = platform.value.variant_required();
        if let Some(d) = check_variant(
            platform.value.name(),
            &variants,
            required,
            variant.as_ref(),
            span,
        ) {
            self.errors.push(d);
            return None;
        }
        if let Some(name) = &artifact_name {
            if let Some(d) = check_artifact_name(platform.value.name(), platform.value.rule(), name)
            {
                self.errors.push(d);
                return None;
            }
        }
        let arch = variant.as_ref().and_then(|v| {
            v.value
                .split_once('-')
                .and_then(|(_, a)| Arch::parse(a))
                .map(|a| Spanned::new(a, v.span))
        });

        let items = self.entry_items(m, &entry_names);
        let (passed, errors) = check_entries(platform.value.name(), &entry_names, &items);
        self.errors.extend(errors);
        let entry = passed.into_iter().last().map(|(_, function)| function);
        let target = match platform.value {
            PlatformName::Node => OutputTarget::Js,
            PlatformName::Web => OutputTarget::Web,
            PlatformName::Native => {
                // No variant is the host's, as `buri test` has always built it.
                let os = match variant.as_ref().map(|v| v.value.as_str()) {
                    Some(v) if v.starts_with("macos-") => NativePlatform::Macos,
                    None if host_platform() == Some(Platform::Macos) => NativePlatform::Macos,
                    _ => NativePlatform::Linux,
                };
                OutputTarget::Native { platform: os, arch }
            }
        };
        Some(Output {
            target,
            artifact_name,
            entry,
            custom: None,
            span,
        })
    }

    /// `entries: [{ name: "main", function: "mainForNode" }]`, as written:
    /// each item's entry and the function filling it. [`check_entries`] holds
    /// them to the platform. `names` are the platform's entries where this
    /// reader can see them, for the fix of an item missing its `name`.
    fn entry_items(&mut self, m: &Message, names: &[&str]) -> Vec<WrittenEntry> {
        let mut out = Vec::new();
        for f in m.all("entries") {
            let items: Vec<&Value> = match &f.value {
                Value::List(items, ..) => items.iter().collect(),
                other => vec![other],
            };
            for item in items {
                let Value::Message(e, span) = item else {
                    let kind = item.kind().to_string();
                    self.wrong_kind(item.span(), "entries", "a block", &kind);
                    continue;
                };
                self.check_known(
                    e,
                    textproto::schema_order("entries"),
                    &[],
                    "an `entries` item",
                );
                let (Some(name), Some(function)) = (
                    self.spanned_string(e, "name"),
                    self.spanned_string(e, "function"),
                ) else {
                    let missing = if e.get("name").is_none() {
                        "name"
                    } else {
                        "function"
                    };
                    if e.get(missing).is_none() {
                        let example = if missing == "name" {
                            names.first().copied().unwrap_or("main")
                        } else {
                            "main"
                        };
                        self.templated("entry-missing-field", *span)
                            .bind("field", missing)
                            .bind("example", example);
                    }
                    continue;
                };
                out.push((name, function));
            }
        }
        out
    }

    /// A `platform` rule.
    fn platform_rule(&mut self, m: &Message, span: Span) -> PlatformRule {
        self.check_known(
            m,
            textproto::schema_order("platform"),
            &[],
            "a `platform` rule",
        );
        let mut entries = Vec::new();
        for f in m.all("entry") {
            let Value::Message(e, entry_span) = &f.value else {
                let kind = f.value.kind().to_string();
                self.wrong_kind(f.value.span(), "entry", "a block", &kind);
                continue;
            };
            self.check_known(e, textproto::schema_order("entry"), &[], "an `entry` block");
            let name = self.spanned_string(e, "name");
            let backend = e.get("backend").and_then(|b| match &b.value {
                Value::Ident(s, sp) => match Backend::parse(s) {
                    Some(backend) => Some(Spanned::new(backend, *sp)),
                    None => {
                        self.templated("build-unknown-word", *sp)
                            .bind("value", s.clone())
                            .bind("expected", "a backend")
                            .bind("expected_plural", "backends")
                            .bind("choices", "NATIVE and JS");
                        None
                    }
                },
                other => {
                    self.templated("build-quoted-word", other.span())
                        .bind("field", "backend")
                        .bind("expected", "a backend")
                        .bind("choices", "NATIVE or JS");
                    None
                }
            });
            let js = self.spanned_string(e, "js");
            let handlers = if e.get("handlers").is_some() {
                let list = self.strings(e, "handlers");
                (!list.is_empty()).then(|| Box::new(list))
            } else {
                None
            };
            let variants = self.strings(e, "variants");
            let variant_required = self.bool_field(e, "variant_required").unwrap_or(false);
            // A field written wrong is reported where it is written; one not
            // written at all is reported here, rather than the entry
            // vanishing from the platform.
            for (field, example) in [("name", "\"main\""), ("backend", "JS")] {
                if e.get(field).is_none() {
                    self.templated("platform-entry-missing-field", *entry_span)
                        .bind("field", field)
                        .bind("example", example);
                }
            }
            let (Some(name), Some(backend)) = (name, backend) else {
                continue;
            };
            if entries
                .iter()
                .any(|known: &PlatformEntry| known.name.value == name.value)
            {
                self.templated("duplicate-platform-entry", name.span)
                    .bind("entry", name.value.clone());
                continue;
            }
            if backend.value == Backend::Native {
                if let Some(js) = &js {
                    self.templated("js-outside-js-entry", js.span)
                        .bind("entry", name.value.clone());
                    continue;
                }
                // A native variant is the target triple, so it has to say one.
                let mut malformed = false;
                for v in &variants {
                    if native_variant(&v.value).is_none() {
                        self.templated("invalid-platform-variant", v.span)
                            .bind("variant", v.value.clone());
                        malformed = true;
                    }
                }
                if malformed {
                    continue;
                }
            }
            entries.push(PlatformEntry {
                name,
                backend,
                js,
                handlers,
                variants,
                variant_required,
                span: *entry_span,
            });
        }
        if m.all("entry").next().is_none() {
            self.templated("platform-missing-entry", span);
        }
        PlatformRule {
            sources: self.buri_sources(m),
            dependencies: self.strings(m, "dependencies"),
            entries,
            assets: self.strings(m, "assets"),
            span,
        }
    }
}

/// Levenshtein-nearest known name, for "did you mean" notes.
///
/// `known` usually arrives from a hash map, so ties are broken by name rather
/// than by whichever candidate came first. A diagnostic that changes between
/// two runs of the same compiler is a diagnostic nobody can test or diff.
pub fn nearest<'a>(word: &str, known: &[&'a str]) -> Option<&'a str> {
    let mut best: Option<(usize, &'a str)> = None;
    for k in known {
        let d = edit_distance(word, k);
        // Only suggest something genuinely close.
        let limit = (word.len().max(k.len()) / 3).max(1);
        if d > limit {
            continue;
        }
        let better = match best {
            None => true,
            Some((bd, bk)) => (d, *k) < (bd, bk),
        };
        if better {
            best = Some((d, k));
        }
    }
    best.map(|(_, k)| k)
}

/// Edits between `a` and `b`, where swapping two neighbouring characters is
/// one edit, since `biuld` is one slip from `build`, not two.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut before: Vec<usize> = Vec::new();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = Vec::with_capacity(prev.len());
        cur.push(i.saturating_add(1));
        let at = |row: &[usize], k: usize| row.get(k).copied().unwrap_or(usize::MAX);
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let mut d = at(&prev, j.saturating_add(1))
                .saturating_add(1)
                .min(at(&cur, j).saturating_add(1))
                .min(at(&prev, j).saturating_add(cost));
            let back = |v: &[char], k: usize| k.checked_sub(1).and_then(|k| v.get(k)).copied();
            if back(&a, i) == Some(*cb) && back(&b, j) == Some(*ca) {
                d = d.min(at(&before, j.wrapping_sub(1)).saturating_add(1));
            }
            cur.push(d);
        }
        before = std::mem::replace(&mut prev, cur);
    }
    prev.last().copied().unwrap_or(0)
}

pub struct ReadResult<T> {
    pub value: T,
    pub document: Document,
    pub errors: Vec<Diagnostic>,
}

pub fn read_build_file(text: &str, file: FileId) -> ReadResult<BuildFile> {
    let parsed = textproto::parse(text, file);
    let mut reader = Reader {
        errors: parsed.errors,
    };
    let message = parsed.document.as_message();
    reader.check_known(&message, BUILD_FILE_RULES, &[], "a build file");

    let library = message
        .get("library")
        .and_then(|f| {
            reader
                .sub_message(&message, "library")
                .map(|(m, _)| (m, f.name_span))
        })
        .map(|(m, keyword)| {
            reader.check_known(
                m,
                textproto::schema_order("library"),
                &[],
                "a `library` rule",
            );
            Library {
                sources: reader.buri_sources(m),
                generators: reader.generators(m),
                dependencies: reader.strings(m, "dependencies"),
                tags: reader.strings_once(m, "tags"),
                admits: reader.rule_admitted(m),
                visibility: reader.visibility(m),
                test: reader.test_suite(m),
                testing: reader.testing_surface(m),
                proofs: reader.proof_suite(m),
                keyword,
            }
        });

    // At the `binary` keyword: a binary's own rule is where a missing
    // main.buri is reported, and the block's brace says nothing.
    let binary = message
        .get("binary")
        .and_then(|f| {
            reader
                .sub_message(&message, "binary")
                .map(|(m, _)| (m, f.name_span))
        })
        .map(|(m, span)| {
            // A binary has no `platforms` field of its own — `outputs` already
            // says — and no `visibility`, because nothing can depend on a binary.
            // The two fields reported below get that one diagnostic, not a second
            // `build-unknown-field` on the same span.
            reader.check_known(
                m,
                textproto::schema_order("binary"),
                &["platforms", "visibility"],
                "a `binary` rule",
            );
            for bad in ["platforms", "visibility"] {
                if let Some(f) = m.get(bad) {
                    let note = if bad == "platforms" {
                        "a binary's `outputs` already name its platforms"
                    } else {
                        "nothing can depend on a binary, so there is no one to be visible to"
                    };
                    // The note is the site's: which of the two fields it is
                    // decides the sentence, and a page holds one note.
                    reader
                        .templated("binary-field-not-allowed", f.name_span)
                        .bind("field", bad)
                        .note(note);
                }
            }
            let (outputs, written) = reader.outputs(m);
            Binary {
                sources: reader.buri_sources(m),
                generators: reader.generators(m),
                dependencies: reader.strings(m, "dependencies"),
                tags: reader.strings_once(m, "tags"),
                outputs,
                written,
                test: reader.test_suite(m),
                span,
            }
        });

    let tool = reader.sub_message(&message, "tool").map(|(m, span)| {
        reader.check_known(m, textproto::schema_order("tool"), &[], "a `tool` rule");
        let mut block = |name: &str| {
            let (b, span) = reader.sub_message(m, name)?;
            reader.check_known(
                b,
                textproto::schema_order(name),
                &[],
                &format!("a `{name}` block"),
            );
            let accepts = reader.accepts(b);
            Some((span, accepts))
        };
        let (check, format, generate) = (block("check"), block("format"), block("generate"));
        Tool {
            sources: reader.buri_sources(m),
            dependencies: reader.strings(m, "dependencies"),
            test: reader.test_suite(m),
            check: check.as_ref().map(|(s, _)| *s),
            format: format.map(|(s, _)| s),
            generate: generate.as_ref().map(|(s, _)| *s),
            check_accepts: check.map(|(_, a)| a).unwrap_or_default(),
            generate_accepts: generate.map(|(_, a)| a).unwrap_or_default(),
            span,
        }
    });

    let platform = reader
        .sub_message(&message, "platform")
        .map(|(m, span)| reader.platform_rule(m, span));

    ReadResult {
        value: BuildFile {
            rules: (library.map(Rule::Library).into_iter())
                .chain(binary.map(Rule::Binary))
                .chain(tool.map(Rule::Tool))
                .collect(),
            platform,
        },
        document: parsed.document,
        errors: reader.errors,
    }
}

pub fn read_repo_config(text: &str, file: FileId) -> ReadResult<RepoConfig> {
    let parsed = textproto::parse(text, file);
    let mut reader = Reader {
        errors: parsed.errors,
    };
    let message = parsed.document.as_message();
    reader.check_known(&message, REPO_FILE_RULES, &[], "REPO.buri");

    let mut tags: Vec<Tag> = Vec::new();
    for f in parsed.document.all("tag") {
        let Value::Message(m, span) = &f.value else {
            reader.templated("tag-not-block", f.value.span());
            continue;
        };
        reader.check_known(m, textproto::schema_order("tag"), &[], "a `tag` block");

        let name_field = m.get("name");
        let name = match name_field.map(|field| &field.value) {
            Some(Value::Str(s, sp)) => Spanned::new(s.clone(), *sp),
            Some(other) => {
                reader.templated("tag-name-not-string", other.span());
                continue;
            }
            None => {
                reader.templated("tag-missing-name", *span);
                continue;
            }
        };

        let mut forbids_tags = Vec::new();
        let mut forbids = Admitted::default();
        if let Some((block, _)) = reader.sub_message(m, "forbids") {
            reader.check_known(
                block,
                textproto::schema_order("forbids"),
                &[],
                "a `forbids` block",
            );
            forbids_tags = reader.strings(block, "tags");
            forbids = reader.admitted(block);
        }

        let mut requires = Admitted::default();
        if let Some((block, _)) = reader.sub_message(m, "requires") {
            reader.check_known(
                block,
                textproto::schema_order("requires"),
                &[],
                "a `requires` block",
            );
            if let Some(t) = block.get("tags") {
                reader.templated("tags-under-requires", t.name_span);
            }
            requires = reader.admitted(block);
        }
        reader.tag_platforms(&name.value, &requires, &forbids);

        // Tags form one flat namespace, so a name declared twice is rejected
        // rather than quietly meaning whichever came first.
        if let Some(prev) = tags.iter().find(|t| t.name.value == name.value) {
            reader
                .templated("duplicate-tag", name.span)
                .bind("tag", name.value.clone())
                .secondary_span(prev.name.span, "first declared here");
            continue;
        }

        tags.push(Tag {
            name,
            doc: reader.string(m, "doc").unwrap_or_default(),
            forbids_tags,
            forbids,
            requires,
            span: *span,
        });
    }

    // Singular, and read like `library` and `binary` are: the first block wins,
    // and an unwritten field is the same as the field written false.
    let mut lint = LintConfig::default();
    if let Some((m, _)) = reader.sub_message(&message, "lint") {
        reader.check_known(m, textproto::schema_order("lint"), &[], "a `lint` block");
        lint.check_during_build = reader.bool_field(m, "check_during_build").unwrap_or(false);
        lint.fail_on_finding = reader.bool_field(m, "fail_on_finding").unwrap_or(false);
        if let Some((rules, _)) = reader.sub_message(m, "rules") {
            lint.rules = reader.lint_rules(rules);
        }
    }

    let languages = reader.languages(&parsed.document);
    let cache_directory = reader
        .string(&message, "cache_directory")
        .filter(|s| !s.is_empty());

    ReadResult {
        value: RepoConfig {
            tags,
            lint,
            languages,
            cache_directory,
        },
        document: parsed.document,
        errors: reader.errors,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one known-field list this module still owns, held to the formatter's.
    ///
    /// Every other list is `textproto::schema_order` itself, so there is
    /// nothing to keep in step. The top level is two lists here and one there —
    /// the formatter cannot tell a `BUILD.buri` from a `REPO.buri` — so this
    /// is what makes the union a fact rather than a comment.
    #[test]
    fn the_two_top_level_lists_are_the_formatter_s_union() {
        let mut halves: Vec<&str> = BUILD_FILE_RULES
            .iter()
            .chain(REPO_FILE_RULES)
            .copied()
            .collect();
        halves.sort_unstable();
        let mut whole: Vec<&str> = textproto::schema_order("").to_vec();
        whole.sort_unstable();
        assert_eq!(halves, whole);
    }

    #[test]
    fn reads_a_library_rule() {
        let src = r#"
library {
  sources: ["cents.buri", "parse.buri"]
  visibility: ["//visibility:public"]

  test {
    sources: ["test/cents.buri"]
  }
}
"#;
        let read = read_build_file(src, FileId(0));
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        let lib = read.value.library().unwrap();
        assert_eq!(lib.sources.len(), 2);
        assert_eq!(
            lib.visibility[0].value,
            crate::build::workspace::Visibility::Public
        );
        assert_eq!(lib.test.as_ref().unwrap().sources.len(), 1);
    }

    #[test]
    fn reads_outputs() {
        let src = "binary {\n  outputs: [\n    { platform: \"native\", variant: \"linux-x86_64\" },\n    \
                   { platform: \"node\", entries: [{ name: \"main\", function: \"run\" }] },\n    \
                   { platform: \"web\" },\n  ]\n}\n";
        let read = read_build_file(src, FileId(0));
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        let b = read.value.binary().unwrap();
        assert_eq!(b.outputs.len(), 3);
        assert_eq!(b.outputs[0].dir(), "native/linux-x86_64");
        assert_eq!(b.outputs[0].platform(), Platform::Linux);
        assert!(b.outputs[0].matches_selector("native"));
        assert!(b.outputs[0].matches_selector("native/linux-x86_64"));
        assert_eq!(b.outputs[1].dir(), "node");
        assert_eq!(b.outputs[1].entry_name(), "run");
        assert_eq!(b.outputs[2].dir(), "web");
        assert_eq!(b.outputs[2].entry_name(), "main");
    }

    /// A page names its own tab from code, so a binary rule has no `web` block
    /// at all: the block and both fields it held are unknown now.
    #[test]
    fn a_binary_has_no_web_block() {
        let src = "binary {\n  web {\n    title: \"Buri Design\"\n  }\n}\n";
        let read = read_build_file(src, FileId(0));
        assert!(!read.errors.is_empty(), "a `web` block must be refused");
    }

    /// The two questions a call site can ask about a platform partition it.
    #[test]
    fn the_platform_enum_is_total() {
        for p in Platform::ALL {
            assert!(!p.slug().is_empty());
            assert_ne!(p.is_javascript(), p.is_native(), "`{}`", p.slug());
        }
        assert!(Platform::Web.is_javascript());
        assert_eq!(Platform::names_phrase(), "native, node, web");
    }

    fn codes(src: &str) -> Vec<String> {
        read_build_file(src, FileId(0))
            .errors
            .iter()
            .filter_map(|e| e.code.clone())
            .collect()
    }

    #[test]
    fn a_native_output_names_one_of_its_variants() {
        // None is the host's.
        assert!(codes("binary {\n  outputs: [{ platform: \"native\" }]\n}\n").is_empty());
        assert_eq!(
            codes("binary {\n  outputs: [{ platform: \"native\", variant: \"linux-mips\" }]\n}\n"),
            ["unknown-platform-variant"]
        );
        assert_eq!(
            codes("binary {\n  outputs: [{ platform: \"node\", variant: \"linux-arm64\" }]\n}\n"),
            ["unknown-platform-variant"]
        );
        assert_eq!(
            codes("binary {\n  outputs: [{ platform: \"deno\" }]\n}\n"),
            ["unknown-platform"]
        );
    }

    /// An unknown variant names every one there is.
    #[test]
    fn an_unknown_variant_lists_the_variants() {
        let read = read_build_file(
            "binary {\n  outputs: [{ platform: \"native\", variant: \"linux-mips\" }]\n}\n",
            FileId(0),
        );
        let d = &read.errors[0];
        assert_eq!(d.message, "`linux-mips` is not a variant of `native`");
        assert_eq!(
            d.notes,
            ["available: linux-arm64, linux-x86_64, macos-arm64, macos-x86_64"]
        );

        let read = read_build_file(
            "binary {\n  outputs: [{ platform: \"node\", variant: \"linux-arm64\" }]\n}\n",
            FileId(0),
        );
        assert_eq!(read.errors[0].notes, ["`node` has no variants"]);
    }

    #[test]
    fn entries_are_a_list_of_names_and_functions() {
        let one = |entries: &str| {
            codes(&format!(
                "binary {{\n  outputs: [{{ platform: \"node\", entries: [{entries}] }}]\n}}\n"
            ))
        };
        assert!(one("{ name: \"main\", function: \"run\" }").is_empty());
        assert_eq!(
            one("{ name: \"fetch\", function: \"go\" }"),
            ["unknown-entry"]
        );
        assert_eq!(
            one("{ name: \"main\", function: \"a\" }, { name: \"main\", function: \"b\" }"),
            ["duplicate-entry"]
        );
        assert_eq!(one("{ function: \"run\" }"), ["entry-missing-field"]);
        assert_eq!(one("{ name: \"main\" }"), ["entry-missing-field"]);
        assert_eq!(
            one("{ main: \"run\" }"),
            ["build-unknown-field", "entry-missing-field"]
        );
    }

    /// A library's list names a repository platform by its label, kept as
    /// written for the workspace to check.
    #[test]
    fn a_list_names_a_repository_platform_by_label() {
        let read = read_build_file(
            "library {\n  platforms: [\"//platform/worker\", \"web\"]\n}\n",
            FileId(0),
        );
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        let admits = read.value.library().unwrap().admits.clone();
        let repository = |label: &str| OutputPlatform::Repository {
            platform: RepoPlatform {
                label: label.into(),
                package: crate::build::workspace::PackageId::FIRST,
                rule: std::sync::Arc::default(),
            },
            backend: Backend::Js,
        };
        let worker = repository("//platform/worker");
        let other = repository("//platform/other");
        assert!(admits.admits(&worker));
        assert!(admits.admits(&OutputPlatform::Bundled(Platform::Web)));
        assert!(!admits.admits(&other));
        assert!(!admits.admits(&OutputPlatform::Bundled(Platform::Js)));

        let read = read_build_file("library {\n  backends: [JS]\n}\n", FileId(0));
        let admits = read.value.library().unwrap().admits.clone();
        assert!(
            admits.admits(&other),
            "a backend admits every platform it builds"
        );
        assert!(!admits.admits(&OutputPlatform::Bundled(Platform::Linux)));
    }

    #[test]
    fn a_platform_rule_is_read() {
        let src = "platform {\n  entry {\n    name: \"fetch\"\n    backend: JS\n    js: \"fetch.mjs\"\n    \
                   variants: [\"a\", \"b\"]\n    variant_required: true\n  }\n}\n";
        let read = read_build_file(src, FileId(0));
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        let rule = read.value.platform.unwrap();
        assert_eq!(rule.entries[0].name.value, "fetch");
        assert_eq!(rule.entries[0].backend.value, Backend::Js);
        assert_eq!(
            rule.entries[0].js.as_ref().map(|j| j.value.as_str()),
            Some("fetch.mjs")
        );
        let variants: Vec<&str> = rule.entries[0]
            .variants
            .iter()
            .map(|v| v.value.as_str())
            .collect();
        assert_eq!(variants, ["a", "b"]);
        assert!(rule.entries[0].variant_required);
        // Variants moved onto each entry.
        assert_eq!(
            codes("platform {\n  variants: [\"a\"]\n  entry {\n    name: \"main\"\n    backend: JS\n  }\n}\n"),
            ["build-unknown-field"]
        );
    }

    #[test]
    fn unknown_field_is_an_error_with_a_suggestion() {
        let read = read_build_file("library {\n  source: []\n}\n", FileId(0));
        assert!(read.errors[0].message.contains("unknown field `source`"));
        // The suggestion is the fix, not background: it is the edit to make.
        assert!(read.errors[0]
            .fix
            .as_deref()
            .is_some_and(|f| f.contains("sources")));
    }

    /// A typo in a `visibility` entry is reported where it is written. Before,
    /// it was silently discarded — which made the library private to everything
    /// and then printed the typo back as if it were in force.
    #[test]
    fn a_visibility_that_is_not_one_is_an_error() {
        let source = "library {\n  visibility: [\"//visibility:pubic\"]\n}\n";
        let read = read_build_file(source, FileId(0));
        let named = read
            .errors
            .iter()
            .any(|e| e.message.contains("//visibility:pubic"));
        assert!(named, "{:#?}", read.errors);
        assert!(read.value.library().unwrap().visibility.is_empty());
    }

    #[test]
    fn a_binary_has_no_visibility() {
        let read = read_build_file("binary {\n  visibility: []\n}\n", FileId(0));
        assert!(read
            .errors
            .iter()
            .any(|e| e.message.contains("no `visibility` field")));
    }

    #[test]
    fn forbids_takes_backends_and_platforms() {
        let src = "tag {\n  name: \"a\"\n  forbids { backends: [JS] }\n}\n";
        let read = read_repo_config(src, FileId(0));
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        let tag = &read.value.tags[0];
        assert!(!tag.admits(&OutputPlatform::Bundled(Platform::Js)));
        assert!(!tag.admits(&OutputPlatform::Bundled(Platform::Web)));
        assert!(tag.admits(&OutputPlatform::Bundled(Platform::Linux)));

        let src = "tag {\n  name: \"a\"\n  forbids { platforms: [\"web\"] }\n}\n";
        let tag = &read_repo_config(src, FileId(0)).value.tags[0];
        assert!(tag.admits(&OutputPlatform::Bundled(Platform::Js)));
        assert!(!tag.admits(&OutputPlatform::Bundled(Platform::Web)));
    }

    #[test]
    fn duplicate_tags_are_rejected() {
        let src = "tag { name: \"a\" }\ntag { name: \"a\" }\n";
        let read = read_repo_config(src, FileId(0));
        assert!(read
            .errors
            .iter()
            .any(|e| e.message.contains("declared twice")));
    }

    /// Both fields, both spelled out, both landing where the struct says.
    #[test]
    fn a_lint_block_is_read() {
        let src = "lint {\n  check_during_build: true\n  fail_on_finding: true\n}\n";
        let read = read_repo_config(src, FileId(0));
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        assert!(read.value.lint.check_during_build);
        assert!(read.value.lint.fail_on_finding);
    }

    /// No block is not a missing answer: it is both fields false, which is the
    /// behaviour the toolchain had before the block existed.
    #[test]
    fn no_lint_block_is_both_fields_false() {
        let read = read_repo_config("tag { name: \"a\" }\n", FileId(0));
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        assert!(!read.value.lint.check_during_build);
        assert!(!read.value.lint.fail_on_finding);

        // And a block that names only one field says nothing about the other.
        let read = read_repo_config("lint { fail_on_finding: true }\n", FileId(0));
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        assert!(!read.value.lint.check_during_build);
        assert!(read.value.lint.fail_on_finding);
    }

    /// The block is closed like every other, and the near miss is the fix.
    #[test]
    fn an_unknown_field_in_the_lint_block_is_rejected() {
        let read = read_repo_config("lint { fail_on_findings: true }\n", FileId(0));
        let d = read
            .errors
            .first()
            .expect("`fail_on_findings` is not a field");
        assert_eq!(
            d.message,
            "unknown field `fail_on_findings` in a `lint` block"
        );
        assert!(
            d.fix
                .as_deref()
                .is_some_and(|f| f.contains("fail_on_finding")),
            "{:#?}",
            d.fix
        );
        assert!(!read.value.lint.fail_on_finding);
    }

    /// A bool is a bare `true` or `false`, so a quoted one is the wrong kind of
    /// value rather than a truthy string.
    #[test]
    fn a_lint_field_that_is_not_a_bool_is_rejected() {
        for src in [
            "lint { check_during_build: \"yes\" }\n",
            "lint { check_during_build: 1 }\n",
        ] {
            let read = read_repo_config(src, FileId(0));
            let named = read
                .errors
                .iter()
                .any(|e| e.message.contains("`true` or `false`"));
            assert!(named, "{src:?}: {:#?}", read.errors);
            assert!(!read.value.lint.check_during_build);
        }
    }

    /// The block as the schema declares it, read: a default, and two rules
    /// written off by name.
    #[test]
    fn a_rules_block_is_read() {
        let src = "lint {\n  check_during_build: true\n  rules {\n    default: ENABLED\n    \
                   ignored_result: false\n    hand_rolled_hex_digits: false\n  }\n}\n";
        let read = read_repo_config(src, FileId(0));
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        let rules = &read.value.lint.rules;
        assert_eq!(rules.default, RuleDefault::Enabled);
        assert!(!rules.enabled("ignored-result"));
        assert!(!rules.enabled("hand-rolled-hex-digits"));
        // Everything else is what it was.
        assert!(rules.enabled("unused-import"));
        assert!(!rules.nothing_turned_off());
        assert_eq!(
            rules.disabled(),
            ["hand-rolled-hex-digits", "ignored-result"]
        );
    }

    /// `enabled(rule) = override.unwrap_or(default)`, and the one interesting
    /// consequence: a disabled default plus a rule written `true` is an allow
    /// list, spelled in the same two fields rather than in a mode of its own.
    #[test]
    fn a_disabled_default_is_an_allow_list() {
        let src = "lint {\n  rules {\n    default: DISABLED\n    unused_import: true\n  }\n}\n";
        let read = read_repo_config(src, FileId(0));
        assert!(read.errors.is_empty(), "{:#?}", read.errors);
        let rules = &read.value.lint.rules;
        assert_eq!(rules.default, RuleDefault::Disabled);
        assert!(rules.enabled("unused-import"));
        assert!(!rules.enabled("unused-variable"));
        assert_eq!(
            rules.disabled().len(),
            crate::documentation::lints::LINTS
                .iter()
                .filter(|l| crate::documentation::lints::on_by_default(l.code))
                .count()
                - 1
        );
    }

    /// No block, and an empty one, are the same claim: every rule that is on
    /// by default runs, and only those. So is a block that writes every rule
    /// it names `true`.
    #[test]
    fn every_rule_runs_until_one_is_written_off() {
        for src in [
            "lint { fail_on_finding: true }\n",
            "lint { rules {} }\n",
            "lint { rules { default: ENABLED } }\n",
            "lint { rules { unused_import: true } }\n",
        ] {
            let read = read_repo_config(src, FileId(0));
            assert!(read.errors.is_empty(), "{src:?}: {:#?}", read.errors);
            assert!(read.value.lint.rules.nothing_turned_off(), "{src:?}");
            assert!(read.value.lint.rules.disabled().is_empty(), "{src:?}");
            for l in crate::documentation::lints::LINTS {
                assert_eq!(
                    read.value.lint.rules.enabled(l.code),
                    crate::documentation::lints::on_by_default(l.code),
                    "{src:?}: {}",
                    l.code
                );
            }
        }
    }

    /// A misspelled rule is the same closed-field refusal every other block
    /// gets, with the rule it is one letter from as the fix. This is the whole
    /// reason the field set is generated from the catalogue: a typo cannot
    /// read as a rule quietly left on.
    #[test]
    fn a_misspelled_rule_is_an_unknown_field() {
        let read = read_repo_config("lint { rules { unused_improt: false } }\n", FileId(0));
        let d = read.errors.first().expect("`unused_improt` is not a rule");
        assert_eq!(
            d.message,
            "unknown field `unused_improt` in a `rules` block"
        );
        assert!(
            d.fix
                .as_deref()
                .is_some_and(|f| f.contains("unused_import")),
            "{:#?}",
            d.fix
        );
        assert!(read.value.lint.rules.nothing_turned_off());

        // A code spelled the way a finding prints it is not a field name
        // either: a textproto field cannot hold a hyphen, and the near miss
        // says which spelling this file wants.
        let read = read_repo_config("lint { rules { unused-import: false } }\n", FileId(0));
        assert!(!read.errors.is_empty());
    }

    /// The default is one of two words, and a third is refused where it is
    /// written rather than read as either of them.
    #[test]
    fn a_rule_default_that_is_not_one_is_rejected() {
        let read = read_repo_config("lint { rules { default: ENABLE } }\n", FileId(0));
        let d = read.errors.first().expect("`ENABLE` is not a rule default");
        assert!(
            d.message.contains("`ENABLE` is not a rule default"),
            "{}",
            d.message
        );
        assert!(
            d.fix.as_deref().is_some_and(|f| f.contains("ENABLED")),
            "{:#?}",
            d.fix
        );
        // And the file is read as if it had not been written, rather than as
        // an allow list nobody asked for.
        assert!(read.value.lint.rules.nothing_turned_off());

        let read = read_repo_config("lint { rules { default: false } }\n", FileId(0));
        assert!(!read.errors.is_empty(), "a bool is not a rule default");
        assert!(read.value.lint.rules.nothing_turned_off());
    }

    /// A rule takes `true` or `false` and nothing else, the same way the two
    /// booleans above it do.
    #[test]
    fn a_rule_that_is_not_a_bool_is_rejected() {
        let read = read_repo_config("lint { rules { dead_code: \"no\" } }\n", FileId(0));
        let named = read
            .errors
            .iter()
            .any(|e| e.message.contains("`true` or `false`"));
        assert!(named, "{:#?}", read.errors);
        assert!(read.value.lint.rules.enabled("dead-code"));
    }

    /// The toolchain pin was removed, so a `REPO.buri` still carrying one is a
    /// `REPO.buri` naming a field that does not exist — the same diagnostic any
    /// other unknown field gets, with no special case remembering the pin.
    ///
    /// The fix names what the file *does* accept rather than guessing: `tag` is
    /// nowhere near `toolchain`, and a suggestion that far away would read as a
    /// rename that never happened.
    #[test]
    fn a_leftover_toolchain_block_is_an_unknown_field() {
        let src = "toolchain {\n  version: \"0.3.0\"\n  sha256: \"00\"\n}\n";
        let read = read_repo_config(src, FileId(0));
        let d = read
            .errors
            .first()
            .expect("a removed field is still a field REPO.buri does not have");
        assert_eq!(d.message, "unknown field `toolchain` in REPO.buri");
        assert_eq!(
            d.fix.as_deref(),
            Some("REPO.buri accepts: tag, lint, language, cache_directory")
        );
        assert!(
            nearest("toolchain", REPO_FILE_RULES).is_none(),
            "a field REPO.buri has was suggested for `toolchain`"
        );
        // The block's contents are not read at all: one diagnostic, on the
        // field that does not exist, rather than one per field inside it.
        assert_eq!(read.errors.len(), 1, "{:#?}", read.errors);
    }
}
