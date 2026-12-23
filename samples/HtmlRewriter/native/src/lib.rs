//! A streaming HTML rewriter for .NET on Cloudflare's `lol_html`.
//!
//! C# sees two classes: `HtmlRules` (what to change; build once, reuse) and `HtmlRewriter`
//! (one per document: `Write` chunks, then `End`).

use lol_html::html_content::ContentType::Html;
use lol_html::{send, OutputSink, Selector};
use std::borrow::Cow;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use taskferry::{dotnet_export, Func, RustError, RustResult};

#[derive(Clone)]
enum Action {
    SetAttribute(String, String),
    RewriteAttribute(String, Func<String, String>),
    Prepend(String),
    Append(String),
    Before(String),
    After(String),
    SetInnerContent(String),
    Remove,
}

impl Action {
    fn apply(&self, element: &mut send::Element<'_, '_>) -> lol_html::HandlerResult {
        match self {
            Action::SetAttribute(name, value) => element.set_attribute(name, value)?,
            Action::RewriteAttribute(name, rewrite) => {
                if let Some(old) = element.get_attribute(name) {
                    // Calls into .NET. A delegate that throws makes `Write` throw.
                    element.set_attribute(name, &rewrite.call_str(&old)?)?;
                }
            }
            Action::Prepend(html) => element.prepend(html, Html),
            Action::Append(html) => element.append(html, Html),
            Action::Before(html) => element.before(html, Html),
            Action::After(html) => element.after(html, Html),
            Action::SetInnerContent(html) => element.set_inner_content(html, Html),
            Action::Remove => element.remove(),
        }
        Ok(())
    }
}

/// The changes to make, as CSS selector + action pairs.
#[dotnet_export]
pub struct HtmlRules {
    rules: RwLock<Vec<(Selector, Action)>>, // shared by concurrent requests
}

#[dotnet_export]
impl HtmlRules {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        HtmlRules {
            rules: RwLock::new(Vec::new()),
        }
    }

    /// Sets an attribute. `value` is written as HTML: only `"` is escaped for you.
    pub fn set_attribute(&self, selector: &str, name: String, value: String) -> RustResult<()> {
        self.add(selector, Action::SetAttribute(name, value))
    }

    /// Passes an attribute's value through `rewrite`. Elements without the attribute are
    /// left alone. The value is as written in the source (`&amp;` is not decoded).
    pub fn rewrite_attribute(
        &self,
        selector: &str,
        name: String,
        rewrite: Func<String, String>,
    ) -> RustResult<()> {
        self.add(selector, Action::RewriteAttribute(name, rewrite))
    }

    /// Inserts `html` as the element's first content.
    pub fn prepend(&self, selector: &str, html: String) -> RustResult<()> {
        self.add(selector, Action::Prepend(html))
    }

    /// Inserts `html` as the element's last content.
    pub fn append(&self, selector: &str, html: String) -> RustResult<()> {
        self.add(selector, Action::Append(html))
    }

    pub fn before(&self, selector: &str, html: String) -> RustResult<()> {
        self.add(selector, Action::Before(html))
    }

    pub fn after(&self, selector: &str, html: String) -> RustResult<()> {
        self.add(selector, Action::After(html))
    }

    pub fn set_inner_content(&self, selector: &str, html: String) -> RustResult<()> {
        self.add(selector, Action::SetInnerContent(html))
    }

    /// Removes the element and its content.
    pub fn remove(&self, selector: &str) -> RustResult<()> {
        self.add(selector, Action::Remove)
    }

    fn add(&self, selector: &str, action: Action) -> RustResult<()> {
        // An invalid or unsupported selector surfaces in C# as `RustFfiException`.
        let selector: Selector = selector
            .parse()
            .map_err(|e| RustError::new(format!("selector `{selector}`: {e}")))?;
        self.rules.write().unwrap().push((selector, action));
        Ok(())
    }
}

/// `try_lock`, so that misuse (two threads, or a delegate calling back in) is an exception
/// instead of a deadlock.
fn lock<T>(mutex: &Mutex<T>) -> RustResult<MutexGuard<'_, T>> {
    mutex
        .try_lock()
        .map_err(|_| RustError::new("already in use: a rewriter handles one document at a time"))
}

/// Collects what `lol_html` emits until `Write` / `End` hands it to .NET.
struct Sink(Arc<Mutex<Vec<u8>>>);

impl OutputSink for Sink {
    fn handle_chunk(&mut self, chunk: &[u8]) {
        // Only this thread holds the rewriter, so the lock is free.
        self.0.lock().unwrap().extend_from_slice(chunk);
    }
}

/// Rewrites one UTF-8 document, chunk by chunk, without building a DOM.
#[dotnet_export]
pub struct HtmlRewriter {
    // `None` once ended or failed: `lol_html` must not be used after an error.
    rewriter: Mutex<Option<send::HtmlRewriter<'static, Sink>>>,
    output: Arc<Mutex<Vec<u8>>>,
}

#[dotnet_export]
impl HtmlRewriter {
    pub fn new(rules: &HtmlRules) -> Self {
        let mut settings = send::Settings::new_send();
        for (selector, action) in rules.rules.read().unwrap().iter().cloned() {
            let handler = send::ElementContentHandlers::default()
                .element(move |element: &mut send::Element<'_, '_>| action.apply(element));
            settings = settings.append_element_content_handler((Cow::Owned(selector), handler));
        }
        let output = Arc::new(Mutex::new(Vec::new()));
        let rewriter = send::HtmlRewriter::new(settings, Sink(output.clone()));
        HtmlRewriter {
            rewriter: Mutex::new(Some(rewriter)),
            output,
        }
    }

    /// Feeds the next chunk and returns the output that is ready (possibly empty).
    /// The returned buffer is Rust's own: .NET reads it in place and frees it on `Dispose`.
    pub fn write(&self, chunk: &[u8]) -> RustResult<Vec<u8>> {
        let mut slot = lock(&self.rewriter)?;
        let mut rewriter = slot.take().ok_or_else(ended)?;
        lock(&self.output)?.reserve(chunk.len() + chunk.len() / 8);
        rewriter.write(chunk)?;
        *slot = Some(rewriter);
        Ok(std::mem::take(&mut *lock(&self.output)?))
    }

    /// Ends the document and returns the rest of the output.
    pub fn end(&self) -> RustResult<Vec<u8>> {
        lock(&self.rewriter)?.take().ok_or_else(ended)?.end()?;
        Ok(std::mem::take(&mut *lock(&self.output)?))
    }
}

fn ended() -> RustError {
    RustError::new("the rewriter has ended or failed")
}
