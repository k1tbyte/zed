use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use collections::{HashMap, HashSet};
use github_releases::{AssetKind, download_server_binary};
use gpui::AsyncApp;
use html_to_markdown::{
    HandleTag, HtmlElement, MarkdownWriter, StartTagOutcome, TagHandler, convert_html_to_markdown,
    markdown,
};
use language::{
    CodeLabel, CodeLabelExt as _, Language, LanguageName, LanguageRegistry, LspAdapter,
    LspAdapterDelegate, LspInstaller,
};
use lsp::{LanguageServerBinary, LanguageServerId, LanguageServerName};
use project::lsp_store::{language_server_settings, resharper_ext::RESHARPER_SERVER_NAME};
use serde::Deserialize;
use smol::{fs, stream::StreamExt as _};
use std::{
    cell::RefCell,
    env::consts,
    future::Future,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use util::{ResultExt as _, fs::remove_matching};

const UNRESOLVED_SYMBOL_PREFIX: &str = "Cannot resolve symbol";
pub(crate) const BACKEND: &str = "JetBrains.VsCode.Backend";
pub(crate) const DEBUGGER_WORKER: &str = "JetBrains.VsCode.Debugger.Worker";

/// Read from `lsp.resharper.settings`.
#[derive(Default, Deserialize)]
struct DownloadSettings {
    /// `{platform}` expands to e.g. `macos-arm64`.
    download_url: Option<String>,
    sha256: Option<String>,
}

/// Opt-in: C# uses it once `languages.CSharp.language_servers` lists `resharper`.
pub fn register(languages: &LanguageRegistry) {
    languages.register_available_lsp_adapter(RESHARPER_SERVER_NAME, Arc::new(ResharperLspAdapter));
}

pub struct ResharperLspAdapter;

pub struct BackendArchive {
    url: String,
    sha256: Option<String>,
    /// Named after the archive, so a new URL installs next to nothing stale.
    directory: String,
}

pub(crate) fn platform() -> Result<&'static str> {
    Ok(match (consts::OS, consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("windows", "aarch64") => "windows-arm64",
        ("windows", "x86_64") => "windows-x64",
        (os, arch) => bail!("ReSharper backend is not available for {os}-{arch}"),
    })
}

pub(crate) fn executable_name(name: &str) -> String {
    format!("{name}{}", consts::EXE_SUFFIX)
}

pub(crate) fn backend_container_dir() -> PathBuf {
    paths::languages_dir().join(RESHARPER_SERVER_NAME.0.as_ref())
}

/// `<version dir>/<platform>`, where the backend executable and the debugger worker live.
async fn backend_dir(version_dir: &Path) -> Option<PathBuf> {
    let backend_dir = version_dir.join(platform().ok()?);
    fs::metadata(backend_dir.join(executable_name(BACKEND)))
        .await
        .ok()?;
    Some(backend_dir)
}

/// The backend directory of the first installed version in `container_dir`.
pub(crate) async fn installed_backend_dir(container_dir: &Path) -> Option<PathBuf> {
    let mut entries = fs::read_dir(container_dir).await.ok()?;
    while let Some(entry) = entries.next().await {
        if let Some(backend_dir) = backend_dir(&entry.ok()?.path()).await {
            return Some(backend_dir);
        }
    }
    None
}

fn server_binary(backend_dir: &Path) -> LanguageServerBinary {
    LanguageServerBinary {
        path: backend_dir.join(executable_name(BACKEND)),
        arguments: vec![
            format!("--ParentPid={}", std::process::id()).into(),
            "--ClientName=zed".into(),
        ],
        env: None,
    }
}

/// Quick doc puts the declaring type on its own line and params/exceptions into header-less
/// tables, which markdown cannot express, so rows become list items.
struct QuickDocLayoutHandler;

impl HandleTag for QuickDocLayoutHandler {
    fn should_handle(&self, tag: &str) -> bool {
        matches!(tag, "div" | "tr")
    }

    fn handle_tag_start(
        &mut self,
        tag: &HtmlElement,
        writer: &mut MarkdownWriter,
    ) -> StartTagOutcome {
        if tag.tag() == "tr" {
            writer.push_str("\n- ");
        } else if tag.has_class("container") {
            writer.push_str("\n");
        }
        StartTagOutcome::Continue
    }
}

fn html_to_markdown(html: &str) -> Result<String> {
    let mut handlers: Vec<TagHandler> = vec![
        Rc::new(RefCell::new(QuickDocLayoutHandler)),
        Rc::new(RefCell::new(markdown::ParagraphHandler)),
        Rc::new(RefCell::new(markdown::HeadingHandler)),
        Rc::new(RefCell::new(markdown::ListHandler)),
        Rc::new(RefCell::new(markdown::StyledTextHandler)),
        Rc::new(RefCell::new(markdown::CodeHandler)),
    ];
    convert_html_to_markdown(html.as_bytes(), &mut handlers)
}

async fn installed_binary(version_dir: &Path) -> Option<LanguageServerBinary> {
    Some(server_binary(&backend_dir(version_dir).await?))
}

impl LspInstaller for ResharperLspAdapter {
    type BinaryVersion = BackendArchive;

    async fn fetch_latest_server_version(
        &self,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: bool,
        cx: &mut AsyncApp,
    ) -> Result<BackendArchive> {
        let settings = cx.update(|cx| {
            language_server_settings(delegate.as_ref(), &RESHARPER_SERVER_NAME, cx)
                .and_then(|settings| settings.settings.clone())
        });
        let DownloadSettings {
            download_url,
            sha256,
        } = settings
            .map(serde_json::from_value)
            .transpose()
            .context("invalid `lsp.resharper.settings`")?
            .unwrap_or_default();
        let url = download_url
            .context("set `lsp.resharper.settings.download_url` to download the ReSharper backend")?
            .replace("{platform}", platform()?);
        let directory = Path::new(&url)
            .file_stem()
            .with_context(|| format!("no archive name in {url}"))?
            .to_string_lossy()
            .into_owned();
        Ok(BackendArchive {
            url,
            sha256,
            directory,
        })
    }

    fn check_if_version_installed(
        &self,
        archive: &BackendArchive,
        container_dir: &PathBuf,
        _: &Arc<dyn LspAdapterDelegate>,
        _: AsyncApp,
    ) -> impl Future<Output = Result<Option<LanguageServerBinary>>> + use<> {
        let version_dir = container_dir.join(&archive.directory);
        async move { Ok(installed_binary(&version_dir).await) }
    }

    fn fetch_server_binary(
        &self,
        archive: BackendArchive,
        container_dir: PathBuf,
        delegate: &Arc<dyn LspAdapterDelegate>,
        _: AsyncApp,
    ) -> impl Future<Output = Result<LanguageServerBinary>> + use<> {
        let delegate = delegate.clone();
        async move {
            let platform = platform()?;
            let version_dir = container_dir.join(&archive.directory);
            download_server_binary(
                delegate.background_executor(),
                delegate.http_client(),
                &archive.url,
                archive.sha256.as_deref(),
                &version_dir,
                AssetKind::Zip,
            )
            .await?;
            remove_matching(&container_dir, |entry| entry != version_dir).await;
            Ok(server_binary(&version_dir.join(platform)))
        }
    }

    async fn cached_server_binary(
        &self,
        container_dir: PathBuf,
        _: &dyn LspAdapterDelegate,
        _: AsyncApp,
    ) -> Option<LanguageServerBinary> {
        let backend_dir = installed_backend_dir(&container_dir).await?;
        Some(server_binary(&backend_dir))
    }
}

#[async_trait(?Send)]
impl LspAdapter for ResharperLspAdapter {
    fn name(&self) -> LanguageServerName {
        RESHARPER_SERVER_NAME
    }

    fn uses_socket_transport(&self) -> bool {
        true
    }

    fn language_ids(&self) -> HashMap<LanguageName, String> {
        HashMap::from_iter([(LanguageName::new_static("CSharp"), "csharp".to_string())])
    }

    /// The backend also reports errors that only follow from an unresolved reference on the same
    /// range (e.g. "Ambiguous invocation" for an unresolved argument), which Rider hides.
    fn process_diagnostics(&self, params: &mut lsp::PublishDiagnosticsParams, _: LanguageServerId) {
        let unresolved_ranges: HashSet<lsp::Range> = params
            .diagnostics
            .iter()
            .filter(|diagnostic| {
                diagnostic
                    .message
                    .as_str()
                    .starts_with(UNRESOLVED_SYMBOL_PREFIX)
            })
            .map(|diagnostic| diagnostic.range)
            .collect();
        params.diagnostics.retain(|diagnostic| {
            diagnostic
                .message
                .as_str()
                .starts_with(UNRESOLVED_SYMBOL_PREFIX)
                || diagnostic.severity != Some(lsp::DiagnosticSeverity::ERROR)
                || !unresolved_ranges.contains(&diagnostic.range)
        });
    }

    async fn label_for_completion(
        &self,
        item: &lsp::CompletionItem,
        language: &Arc<Language>,
    ) -> Option<CodeLabel> {
        use lsp::CompletionItemKind as Kind;
        let mut label = CodeLabel::fallback_for_completion(item, Some(language));
        // ReSharper filters on the server and sends an empty `filterText`, which would render
        // the whole label as a muted suffix.
        if item.filter_text.as_deref() == Some("") {
            label.filter_range = 0..item.label.len();
        }
        // The C# grammar captures properties only as `property.definition`.
        if label.runs.is_empty()
            && matches!(item.kind, Some(Kind::PROPERTY | Kind::FIELD))
            && let Some(highlight_id) = language
                .grammar()
                .and_then(|grammar| grammar.highlight_id_for_name("property.definition"))
        {
            label.runs.push((0..item.label.len(), highlight_id));
        }
        Some(label)
    }

    /// ReSharper sends quick docs as HTML inside markdown, which Zed would show verbatim.
    fn process_hover(&self, hover: &mut lsp::Hover) {
        if let lsp::HoverContents::Markup(content) = &mut hover.contents
            && let Some(markdown) = html_to_markdown(&content.value).log_err()
        {
            content.value = markdown;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ResharperLspAdapter, html_to_markdown};
    use language::{Language, LanguageConfig, LspAdapter as _};
    use lsp::{
        CompletionItem, CompletionItemKind, Diagnostic, DiagnosticSeverity, LanguageServerId,
        Position, PublishDiagnosticsParams, Range, Uri,
    };
    use std::sync::Arc;

    fn diagnostic(line: u32, severity: DiagnosticSeverity, message: &str) -> Diagnostic {
        Diagnostic {
            range: Range::new(Position::new(line, 18), Position::new(line, 25)),
            severity: Some(severity),
            message: message.to_string().into(),
            ..Diagnostic::default()
        }
    }

    #[test]
    fn test_unresolved_symbol_hides_errors_on_same_range() {
        let mut params = PublishDiagnosticsParams {
            uri: Uri::from_file_path("/root/Program.cs").expect("valid path"),
            diagnostics: vec![
                diagnostic(1, DiagnosticSeverity::ERROR, "Ambiguous invocation."),
                diagnostic(
                    1,
                    DiagnosticSeverity::ERROR,
                    "Cannot resolve symbol 'greting'",
                ),
                diagnostic(1, DiagnosticSeverity::WARNING, "Some warning"),
                diagnostic(2, DiagnosticSeverity::ERROR, "Ambiguous invocation."),
            ],
            version: None,
        };
        ResharperLspAdapter.process_diagnostics(&mut params, LanguageServerId(0));
        let messages: Vec<_> = params
            .diagnostics
            .iter()
            .map(|diagnostic| (diagnostic.range.start.line, diagnostic.message.as_str()))
            .collect();
        assert_eq!(
            messages,
            [
                (1, "Cannot resolve symbol 'greting'"),
                (1, "Some warning"),
                (2, "Ambiguous invocation."),
            ]
        );
    }

    #[gpui::test]
    async fn test_empty_filter_text_keeps_label_primary() {
        let language = Arc::new(Language::new(LanguageConfig::default(), None));
        let item = CompletionItem {
            label: "Length".to_string(),
            kind: Some(CompletionItemKind::PROPERTY),
            filter_text: Some(String::new()),
            label_details: Some(lsp::CompletionItemLabelDetails {
                detail: Some(" ".to_string()),
                description: Some("int".to_string()),
            }),
            ..CompletionItem::default()
        };
        let label = ResharperLspAdapter
            .label_for_completion(&item, &language)
            .await
            .expect("label");
        assert_eq!(label.text, "Length int");
        assert_eq!(label.filter_range, 0.."Length".len());
    }

    #[test]
    fn test_quick_doc_keeps_generic_arguments() {
        let html = "<div class='definition'><pre><div class='signature'>local variable <a title=\"System.Collections.Generic.List\" href=\"command:resharper.goToSymbol?%5B%22T%3ASystem.Collections.Generic.List%25601%22%5D\">List</a>&lt;<a title=\"System.String\" href=\"command:resharper.goToSymbol?%5B%22T%3ASystem.String%22%5D\">string</a>&gt; <b>names</b></div></pre></div>";
        assert_eq!(
            html_to_markdown(html).expect("valid html").trim(),
            "```\nlocal variable List<string> names\n```"
        );
    }

    #[test]
    fn test_quick_doc_html_to_markdown() {
        let html = "<div class='definition'><pre><div class='signature'>public static <a title=\"System.Void\" href=\"command:resharper.goToSymbol?%5B%22T%3ASystem.Void%22%5D\">void</a> <b>WriteLine</b>(<a title=\"System.Boolean\" href=\"command:resharper.goToSymbol?%5B%22T%3ASystem.Boolean%22%5D\">bool</a>&nbsp;value)</div><div class='container'> in class <a title=\"System.Console\" href=\"command:resharper.goToSymbol?%5B%22T%3ASystem.Console%22%5D\">System.Console</a></div></pre></div><h5>Summary</h5><div>Writes the text representation of the specified Boolean value, followed by the current line terminator, to the standard output stream.</div><table><h5>Params</h5><div><table>\n<tr><td class=\"pdef\">value: </td><td>The value to write.</td></tr>\n</table>\n</div><h5>Exceptions</h5><div><table>\n<tr><td class=\"pdef\"><a title=\"IOException\" href=\"command:resharper.goToSymbol?%5B%22T%3ASystem.IO.IOException%22%5D\">IOException</a>: </td><td>An I/O error occurred.</td></tr>\n</table>\n</div></table>";
        let markdown = html_to_markdown(html).expect("valid html");
        assert_eq!(
            markdown.trim(),
            "```\npublic static void WriteLine(bool\u{a0}value)\n in class System.Console\n```\n\n\
             ##### Summary\n\nWrites the text representation of the specified Boolean value, followed by the current line terminator, to the standard output stream.\n\n\
             ##### Params\n\n- value: The value to write.\n\n\
             ##### Exceptions\n\n- IOException: An I/O error occurred."
        );
    }
}
