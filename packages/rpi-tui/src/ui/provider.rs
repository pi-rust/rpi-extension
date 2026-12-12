use super::{safe_text, DialogEditor, Question, Screen};
use crate::provider_auth::ProviderForm;
use rpi_tui::{
    Container, DynamicBorder, Focusable, Input, SelectItem, SelectList, Spacer, Text, TUI,
};
use std::sync::Arc;

impl Screen {
    pub(crate) fn provider_login(&self, provider: &str) {
        self.provider_frame(
            &format!("Login · {provider}"),
            &format!("API key for {provider}"),
            "Paste API key, then press Enter",
            true,
            false,
            "Enter saves to auth.json · Esc cancels",
        );
    }

    pub(crate) fn provider_form(&self, form: &ProviderForm) {
        let (title, question, placeholder) = form.prompt();
        let hint = if form.protocol() {
            "Enter selects · Esc cancels"
        } else {
            "Enter next · Esc cancels (empty Enter also cancels)"
        };
        self.provider_frame(
            &title,
            question,
            placeholder,
            form.masked(),
            form.protocol(),
            hint,
        );
    }

    fn provider_frame(
        &self,
        title: &str,
        prompt: &str,
        placeholder: &str,
        masked: bool,
        protocol: bool,
        hint: &str,
    ) {
        let id = format!("provider:{title}");
        let mut question = self.question.lock().expect("question editor");
        if question.as_ref().is_some_and(|q| q.id == id) {
            return;
        }
        if let Some(previous) = question.take() {
            previous.editor.focus(false);
        }
        self.dialog.clear();
        self.clear_completion();
        self.editor.set_focused(false);
        let editor = if protocol {
            let choices = vec![
                SelectItem::new("1", "OpenAI Completions")
                    .with_description("OpenAI Chat Completions 兼容接口"),
                SelectItem::new("2", "Anthropic Messages")
                    .with_description("Anthropic Messages 兼容接口"),
                SelectItem::new("3", "OpenAI Responses").with_description("OpenAI Responses 接口"),
            ];
            DialogEditor::Protocol(Arc::new(SelectList::new(choices, 3)))
        } else {
            let input = Arc::new(Input::with_placeholder(placeholder));
            input.set_masked(masked);
            DialogEditor::SingleLine(input)
        };
        editor.focus(true);
        let frame = Arc::new(Container::new());
        frame.add_child(Arc::new(DynamicBorder::new()));
        frame.add_child(Arc::new(Spacer::new(1)));
        frame.add_child(Arc::new(Text::new(safe_text(title), 0, 0)));
        frame.add_child(Arc::new(Text::new(safe_text(prompt), 0, 0)));
        frame.add_child(Arc::new(Spacer::new(1)));
        frame.add_child(editor.component());
        frame.add_child(Arc::new(Spacer::new(1)));
        frame.add_child(Arc::new(Text::new(hint.to_owned(), 0, 0)));
        frame.add_child(Arc::new(Spacer::new(1)));
        frame.add_child(Arc::new(DynamicBorder::new()));
        self.editor_slot.replace_children(vec![frame]);
        self.terminal.set_focus(Some(editor.component()));
        *question = Some(Question { id, editor });
        self.terminal.request_render(false);
    }
}
