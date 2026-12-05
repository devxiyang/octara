use super::{EditorAction, EditorEvent, EditorSession, EditorSlot, TextGeometry};

/// A host's speculative view of an editor while synchronous platform queries
/// run ahead of the retained tree. Cloning shares text and rich metadata.
#[doc(hidden)]
pub struct EditorMirror(EditorSlot);

impl EditorMirror {
    pub fn new(slot: &EditorSlot) -> Self {
        Self(EditorSlot {
            value: slot.value.clone(),
            rich: slot.rich.clone(),
            value_rev: slot.value_rev,
            document_rev: slot.document_rev,
            session_gen: slot.session_gen,
            composition: slot.composition.clone(),
            selection: slot.selection,
            undo: slot.undo.clone(),
            column: slot.column,
            secure: slot.secure,
            placeholder: slot.placeholder.clone(),
            multiline: slot.multiline,
            rows: slot.rows,
            submit_on_enter: slot.submit_on_enter,
            revealed: slot.revealed,
            input_traits: slot.input_traits,
        })
    }

    pub fn editor(&self) -> &EditorSlot {
        &self.0
    }

    /// Checks whether a restyled document preserves the coordinates and atomic ranges used by pending edits.
    pub fn same_editing_state(&self, other: &Self) -> bool {
        let left = &self.0;
        let right = &other.0;
        left.selection == right.selection
            && left.value == right.value
            && left.secure == right.secure
            && left.rich.atoms == right.rich.atoms
            && match (&left.composition, &right.composition) {
                (None, None) => true,
                (Some(left), Some(right)) => {
                    left.text == right.text
                        && left.marked == right.marked
                        && left.selection == right.selection
                        && left.clauses == right.clauses
                        && left.rich.atoms == right.rich.atoms
                }
                _ => false,
            }
    }

    pub fn apply(&mut self, event: EditorEvent) -> bool {
        self.apply_with_geometry(event, None)
    }

    /// Applies a speculative event and reports whether the document revision advanced.
    pub fn apply_with_geometry(&mut self, event: EditorEvent, geometry: Option<&TextGeometry>) -> bool {
        let id = event.session();
        let rev = self.0.document_rev;
        let session = EditorSession { id, slot: &self.0 };
        let update = match session.route_with_geometry(event, geometry) {
            Ok(EditorAction::Apply(update)) => update,
            Ok(EditorAction::Propose(proposal)) => proposal.into_update(true),
            _ => return false,
        };
        self.0.apply_update(id.tree, id.node, update);
        self.0.document_rev != rev
    }
}

impl Clone for EditorMirror {
    fn clone(&self) -> Self {
        Self::new(&self.0)
    }
}

impl PartialEq for EditorMirror {
    fn eq(&self, other: &Self) -> bool {
        self.0.selection == other.0.selection
            && self.0.rich == other.0.rich
            && self.0.value == other.0.value
            && self.0.composition == other.0.composition
    }
}
