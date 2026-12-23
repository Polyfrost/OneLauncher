use std::cell::{Cell, RefCell};
use std::rc::Rc;

use freya::prelude::*;

#[derive(Clone, Default)]
pub struct OverlayClaims(Rc<RefCell<Vec<Claim>>>);

struct Claim {
    owner: ScopeId,
    dialog: bool,
}

/// The claiming components around the current one.
#[derive(Clone, Default)]
pub struct EnclosingOverlays(Vec<ScopeId>);

impl EnclosingOverlays {
    /// Whether no overlay is open over a component inside these.
    pub fn on_top(&self, claims: &OverlayClaims) -> bool {
        claims
            .0
            .borrow()
            .last()
            .is_none_or(|top| self.0.contains(&top.owner))
    }
}

impl OverlayClaims {
    /// Whether anything on screen currently owns Escape and mouse-back.
    pub fn any(&self) -> bool {
        !self.0.borrow().is_empty()
    }

    /// Whether a dialog is open, not just a menu or a panel beside its button
    pub fn any_dialog(&self) -> bool {
        self.0.borrow().iter().any(|claim| claim.dialog)
    }

    fn acquire(&self, owner: ScopeId, dialog: bool) {
        self.0.borrow_mut().push(Claim { owner, dialog });
    }

    fn release(&self, owner: ScopeId) {
        let mut open = self.0.borrow_mut();
        let held = open.iter().rposition(|claim| claim.owner == owner);
        debug_assert!(
            held.is_some(),
            "overlay claim released without a matching acquire"
        );
        if let Some(held) = held {
            open.remove(held);
        }
    }
}

pub fn use_provide_overlay_claims() {
    use_provide_root_context(OverlayClaims::default);
}

/// Falls back to a detached counter outside `RootLayout` so a claim raised there
/// degrades to "nothing claimed" instead of taking the app down.
pub fn use_overlay_claims() -> OverlayClaims {
    try_consume_root_context::<OverlayClaims>().unwrap_or_default()
}

pub fn use_enclosing_overlays() -> EnclosingOverlays {
    use_hook(|| try_consume_context().unwrap_or_default())
}

fn use_overlay_owner() -> ScopeId {
    use_hook(|| {
        let owner = current_scope_id();
        let mut enclosing = try_consume_context::<EnclosingOverlays>().unwrap_or_default();
        enclosing.0.push(owner);
        provide_context(enclosing);
        owner
    })
}

pub fn use_overlay_claim() {
    let owner = use_overlay_owner();
    let claims = use_hook(use_overlay_claims);
    let released = claims.clone();

    use_hook(move || claims.acquire(owner, false));
    use_drop(move || released.release(owner));
}

pub fn use_overlay_claim_when(active: bool) {
    use_popup_claim_when(active, false);
}

pub fn use_popup_claim_when(active: bool, dialog: bool) {
    let owner = use_overlay_owner();
    let claims = use_hook(use_overlay_claims);
    let held = use_hook(|| Rc::new(Cell::new(false)));

    if held.get() != active {
        held.set(active);
        if active {
            claims.acquire(owner, dialog);
        } else {
            claims.release(owner);
        }
    }

    let released = claims;
    let held_at_drop = held;
    use_drop(move || {
        if held_at_drop.get() {
            released.release(owner);
        }
    });
}
