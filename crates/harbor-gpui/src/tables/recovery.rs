use super::*;
use harbor_core::database::TableChangeRequest;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct RowDraft {
    profile: String,
    target: String,
    pub(super) request: TableChangeRequest,
}

impl RowDraft {
    pub(crate) fn matches(&self, connection: &Connection, spec: &TableSpec) -> bool {
        spec.equality_filters.is_empty()
            && self.profile == connection.profile_id
            && self.request.database == spec.database
            && self.request.schema == spec.schema
            && self.request.table == spec.table
            && self.target == connection.session.recovery_target()
    }
}

impl TableView {
    pub(crate) fn row_draft(&self) -> Option<RowDraft> {
        if !self.dirty() || !self.spec.equality_filters.is_empty() {
            return None;
        }
        Some(RowDraft {
            profile: self.connection.profile_id.clone(),
            target: self.connection.session.recovery_target(),
            request: self.change_request()?,
        })
    }

    // Keep the original keys and optimistic row versions. Row indices from the
    // previous process are invalid even when the current page looks identical.
    pub(crate) fn offer_recovery(&mut self, draft: RowDraft, cx: &mut Context<Self>) {
        if !draft.matches(&self.connection, &self.spec) || self.dirty() {
            self.error = "Saved changes belong to a different account, endpoint or table.".into();
        } else {
            self.recovered = Some(draft);
        }
        self.changed(cx);
    }

    pub(super) fn recovery_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let busy = self.busy() || self.session_busy;
        row()
            .px_3()
            .py_1()
            .child(hint(cx, "Recovered table changes. Check for prior commits.").flex_1())
            .child(
                btn("review-recovered", "Review changes")
                    .disabled(busy || !self.connection.can_edit_rows(&self.spec))
                    .on_click(cx.listener(|this, _, w, cx| this.review(w, cx))),
            )
            .child(
                btn("discard-recovered", "Discard")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.recovered = None;
                        cx.emit(Event::RowDraftChanged);
                        this.error.clear();
                        this.changed(cx);
                    })),
            )
    }
}
