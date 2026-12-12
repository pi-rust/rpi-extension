use super::{safe_text, DialogEditor, Question, Screen};
use crate::provider_auth::{Login, ProviderForm};
use rpi_tui::{
    Container, DynamicBorder, Focusable, Input, SelectItem, SelectList, Spacer, Text, TUI,
};
use std::sync::Arc;

enum Field<'a> {
    Text(&'a str, bool),
    Protocol,
    OAuth(&'a str),
    Waiting,
}

impl Screen {
    pub(crate) fn provider_login(&self, login: &Login) {
        match login {
            Login::Key(provider) => self.provider_frame(
                &format!("Login · {provider}"),
                &format!("API key for {provider}"),
                Field::Text("Paste API key, then press Enter", true),
                "Enter saves to auth.json · Esc cancels",
            ),
            Login::Interaction {
                provider,
                title,
                details,
            } => self.provider_frame(
                &format!("OAuth login · {provider}"),
                title,
                Field::OAuth(details),
                "Enter submits · Esc cancels this OAuth flow",
            ),
            Login::Waiting {
                provider, action, ..
            } => self.provider_frame(
                "Provider authentication",
                &action.status(provider),
                Field::Waiting,
                "OAuth is running · wait for the provider response",
            ),
        }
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
            if form.protocol() {
                Field::Protocol
            } else {
                Field::Text(placeholder, form.masked())
            },
            hint,
        );
    }

    fn provider_frame(&self, title: &str, prompt: &str, field: Field<'_>, hint: &str) {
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
        let mut details = None;
        let editor = match field {
            Field::Protocol => {
                let choices = vec![
                    SelectItem::new("1", "OpenAI Completions")
                        .with_description("OpenAI Chat Completions 兼容接口"),
                    SelectItem::new("2", "Anthropic Messages")
                        .with_description("Anthropic Messages 兼容接口"),
                    SelectItem::new("3", "OpenAI Responses")
                        .with_description("OpenAI Responses 接口"),
                ];
                DialogEditor::Protocol(Arc::new(SelectList::new(choices, 3)))
            }
            Field::Waiting => DialogEditor::Waiting,
            Field::Text(placeholder, masked) => single_line(placeholder, masked),
            Field::OAuth(instructions) => {
                details = Some(instructions);
                single_line("Paste OAuth code or response", true)
            }
        };
        editor.focus(true);
        let frame = Arc::new(Container::new());
        frame.add_child(Arc::new(DynamicBorder::new()));
        frame.add_child(Arc::new(Spacer::new(1)));
        frame.add_child(Arc::new(Text::new(safe_text(title), 0, 0)));
        frame.add_child(Arc::new(Text::new(safe_text(prompt), 0, 0)));
        frame.add_child(Arc::new(Spacer::new(1)));
        if let Some(instructions) = details {
            frame.add_child(Arc::new(Text::new(safe_text(instructions), 0, 0)));
            frame.add_child(Arc::new(Spacer::new(1)));
        }
        frame.add_child(editor.component());
        frame.add_child(Arc::new(Spacer::new(1)));
        frame.add_child(Arc::new(Text::new(hint.to_owned(), 0, 0)));
        frame.add_child(Arc::new(Spacer::new(1)));
        frame.add_child(Arc::new(DynamicBorder::new()));
        self.editor_slot.replace_children(vec![frame]);
        self.terminal
            .set_focus((!matches!(editor, DialogEditor::Waiting)).then(|| editor.component()));
        *question = Some(Question { id, editor });
        self.terminal.request_render(false);
    }
}

fn single_line(placeholder: &str, masked: bool) -> DialogEditor {
    let input = Arc::new(Input::with_placeholder(placeholder));
    input.set_masked(masked);
    DialogEditor::SingleLine(input)
}
