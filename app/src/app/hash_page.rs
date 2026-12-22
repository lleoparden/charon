//! File hash page: MD5, SHA-1, SHA-256 and SHA-512 of a file, and a check against a pasted value.

use super::*;
use charon_core::hash::{self, ALGOS};
use gpui_kit::component::input::{Input, InputEvent, InputState};

pub(super) struct Hasher {
    pub(super) file: Option<PathBuf>,
    /// (algorithm, digest or error); None while working.
    result: Arc<Mutex<Option<Vec<(&'static str, Result<String, String>)>>>>,
    expected: Entity<InputState>,
    wanted: String,
    _sub: Subscription,
}

impl Hasher {
    pub(super) fn new(window: &mut Window, cx: &mut Context<CharonApp>) -> Self {
        let expected = cx.new(|cx| InputState::new(window, cx).placeholder("Paste the code from the download page"));
        let sub = cx.subscribe_in(&expected, window, |this: &mut CharonApp, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.hasher.wanted = state.read(cx).value().to_string();
                cx.notify();
            }
        });
        Self { file: None, result: Default::default(), expected, wanted: String::new(), _sub: sub }
    }
}

impl CharonApp {
    /// Hashes a file in the background (also used by Explorer's right-click entry).
    pub(super) fn hash_file(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        self.hasher.file = Some(file.clone());
        *self.hasher.result.lock().unwrap() = None;
        let (slot, shared) = (self.hasher.result.clone(), self.shared.clone());
        std::thread::spawn(move || {
            let r = ALGOS.iter().map(|a| (*a, hash::digest(&file, a).map_err(|e| format!("{e:#}")))).collect();
            *slot.lock().unwrap() = Some(r);
            shared.lock().unwrap().dirty = true;
        });
        cx.notify();
    }

    fn pick_hash_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Hash".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = paths.await {
                if let Some(p) = p.into_iter().next() {
                    let _ = this.update(cx, |app, cx| app.hash_file(p, cx));
                }
            }
        })
        .detach();
    }

    pub(super) fn hash_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let pick = Button::new("hash-pick").primary().icon(Icon::new(IconName::FolderOpen)).label(if self.hasher.file.is_some() { "Another file…" } else { "Pick a file…" }).on_click(cx.listener(|this, _, _, cx| this.pick_hash_file(cx)));
        let Some(file) = self.hasher.file.clone() else {
            return v_flex().gap_3().child(h_flex().child(pick)).child(empty_state(IconName::FingerprintPattern, "Check that a download is genuine", "1. Pick the file you downloaded.  2. Copy the long code its download page shows, often called SHA-256 or checksum.  3. Paste it here, and Charon tells you if they match.", None, cx)).into_any_element();
        };
        let size = std::fs::metadata(&file).map(|m| fmt_size(m.len())).unwrap_or_default();
        let result = self.hasher.result.lock().unwrap().clone();
        let digests: Vec<(&str, String)> = result.iter().flatten().filter_map(|(a, r)| r.as_ref().ok().map(|d| (*a, d.clone()))).collect();
        let wanted = self.hasher.wanted.trim().to_string();
        let hit = hash::matches(&digests, &wanted);

        let rows: Vec<AnyElement> = match &result {
            None => vec![v_flex().gap_2().child(Progress::new("hash-wait").loading(true)).child(div().text_size(ui::SM).text_color(theme.muted_foreground).child("Reading the file…")).into_any_element()],
            Some(list) => list
                .iter()
                .map(|(algo, r)| {
                    let name = match *algo { "SHA1" => "SHA-1", "SHA256" => "SHA-256", "SHA512" => "SHA-512", a => a };
                    let matched = hit == Some(*algo);
                    let value = r.clone().unwrap_or_else(|e| e);
                    let copy = value.clone();
                    h_flex()
                        .gap_3()
                        .items_center()
                        .px_4()
                        .py_3()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(if matched { theme.success } else { theme.border })
                        .child(div().w(px(72.)).flex_none().text_size(ui::SM).font_weight(FontWeight::MEDIUM).child(name))
                        .child(div().flex_1().min_w_0().text_size(ui::SM).font_family(theme.mono_font_family.clone()).text_color(if r.is_ok() { theme.foreground } else { theme.danger }).child(value))
                        .when(matched, |d| d.child(div().text_size(ui::SM).text_color(theme.success).child("Matches")))
                        .when(r.is_ok(), |d| {
                            d.child(Button::new(SharedString::from(format!("copy-{algo}"))).small().ghost().icon(Icon::new(IconName::Copy)).tooltip("Copy").on_click(move |_, window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                                toast(window, cx, format!("{name} copied"));
                            }))
                        })
                        .into_any_element()
                })
                .collect(),
        };
        let verdict = (!wanted.is_empty() && result.is_some()).then(|| match hit {
            Some(a) => div().text_size(ui::SM).text_color(theme.success).child(format!("It matches ({}). This is the real file, undamaged.", a.replace("SHA", "SHA-"))),
            None => div().text_size(ui::SM).text_color(theme.danger).child("It doesn't match. The file is damaged or isn't the real one, so don't open it."),
        });
        v_flex()
            .gap_3()
            .child(h_flex().gap_3().items_center().child(pick).child(v_flex().min_w_0().child(div().text_size(ui::SM).font_weight(FontWeight::MEDIUM).truncate().child(file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())).child(div().text_size(ui::XS).text_color(theme.muted_foreground).truncate().child(format!("{size}  ·  {}", file.display())))))
            .child(div().max_w(px(640.)).child(Input::new(&self.hasher.expected).prefix(Icon::new(IconName::ShieldCheck).small()).cleanable(true)))
            .children(verdict)
            .child(ui::section_title("This file's codes", cx))
            .child(v_flex().children(ui::list_panel(rows, cx)))
            .into_any_element()
    }
}
