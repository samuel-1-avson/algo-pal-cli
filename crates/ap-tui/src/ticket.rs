//! The app's paper order ticket (AP-023 T-04a).
//!
//! The ticket is a small keyboard form over the daemon's narrow app tier:
//! `order.preview` records a paper intent and returns the risk checks,
//! `order.confirm` turns an approved, still-pending intent into an order, and
//! `order.cancel` asks to cancel one working order. Confirming is deliberate:
//! after a preview is approved, the operator types `PLACE` and presses Enter,
//! the same typed-word guard as the `[KILL]` control. The ticket can only ask
//! for these paper operations; it has no flatten, kill-clear or live switch.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde_json::{Value, json};

use crate::action::Action;

/// The word that confirms an approved preview.
pub const CONFIRM_WORD: &str = "PLACE";

/// The form fields, in order.
pub const FIELD_LABELS: [&str; 5] = ["Symbol", "Side", "Type", "Qty", "Price"];

/// How long the daemon has to answer a ticket call.
pub const ANSWER_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Where the ticket is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Stage {
    /// Not open.
    #[default]
    Closed,
    /// Editing the five fields.
    Form,
    /// Waiting for `order.preview`.
    SendingPreview,
    /// Showing the preview's verdict and checks.
    Preview,
    /// Typing `PLACE` to confirm the approved preview.
    Confirm,
    /// Waiting for `order.confirm`.
    SendingConfirm,
    /// Showing the confirm answer.
    Done,
    /// Typing the order id to cancel.
    CancelId,
    /// Waiting for `order.cancel`.
    SendingCancel,
    /// Showing the cancel answer.
    CancelDone,
}

/// The ticket's state; all of it is plain data so the reducer stays pure.
#[derive(Debug, Clone, PartialEq)]
pub struct TicketControl {
    stage: Stage,
    fields: [String; 5],
    field: usize,
    word: String,
    answer: Option<ap_api::TicketAnswer>,
    message: Option<String>,
}

impl Default for TicketControl {
    fn default() -> Self {
        Self {
            stage: Stage::Closed,
            fields: [
                "BTC/USD".to_owned(),
                "buy".to_owned(),
                "market".to_owned(),
                "1".to_owned(),
                String::new(),
            ],
            field: 0,
            word: String::new(),
            answer: None,
            message: None,
        }
    }
}

impl TicketControl {
    /// Whether the ticket takes every key.
    #[must_use]
    pub const fn visible(&self) -> bool {
        !matches!(self.stage, Stage::Closed)
    }

    /// Where the ticket is.
    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// Whether a preview or confirm/cancel request is in flight.
    #[must_use]
    pub const fn sending(&self) -> bool {
        matches!(
            self.stage,
            Stage::SendingPreview | Stage::SendingConfirm | Stage::SendingCancel
        )
    }

    /// The form values.
    #[must_use]
    pub fn fields(&self) -> &[String; 5] {
        &self.fields
    }

    /// The focused field index.
    #[must_use]
    pub const fn field(&self) -> usize {
        self.field
    }

    /// The typed word (confirmation or order id).
    #[must_use]
    pub fn word(&self) -> &str {
        &self.word
    }

    /// The last daemon answer.
    #[must_use]
    pub const fn answer(&self) -> Option<&ap_api::TicketAnswer> {
        self.answer.as_ref()
    }

    /// A local validation or confirmation message.
    #[must_use]
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// The preview data, when a preview has answered.
    #[must_use]
    pub fn preview(&self) -> Option<&Value> {
        match (&self.stage, self.answer.as_ref()) {
            (Stage::Preview | Stage::Confirm, Some(answer))
                if matches!(
                    answer,
                    ap_api::TicketAnswer::Done(_) | ap_api::TicketAnswer::Blocked(_)
                ) =>
            {
                match answer {
                    ap_api::TicketAnswer::Done(data) | ap_api::TicketAnswer::Blocked(data) => {
                        Some(data)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether the preview was approved; only an approved preview may confirm.
    #[must_use]
    pub fn preview_approved(&self) -> bool {
        self.preview()
            .and_then(|data| data["approved"].as_bool())
            .unwrap_or(false)
    }

    pub(crate) fn open(&mut self, symbol: &str) {
        if !symbol.trim().is_empty() {
            self.fields[0] = symbol.to_ascii_uppercase();
        }
        self.stage = Stage::Form;
        self.field = 0;
        self.word.clear();
        self.answer = None;
        self.message = None;
    }

    pub(crate) fn close(&mut self) {
        self.stage = Stage::Closed;
        self.word.clear();
        self.answer = None;
        self.message = None;
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.message = Some(message.into());
    }

    pub(crate) fn up(&mut self) {
        if self.stage == Stage::Form {
            self.field = self.field.saturating_sub(1);
            self.message = None;
        }
    }

    pub(crate) fn down(&mut self) {
        if self.stage == Stage::Form && self.field + 1 < self.fields.len() {
            self.field += 1;
            self.message = None;
        }
    }

    pub(crate) fn left(&mut self) {
        if self.stage == Stage::Form {
            match self.field {
                1 => "buy".clone_into(&mut self.fields[1]),
                2 => "market".clone_into(&mut self.fields[2]),
                4 => self.fields[4].clear(),
                _ => {}
            }
        }
    }

    pub(crate) fn right(&mut self) {
        if self.stage == Stage::Form {
            match self.field {
                1 => "sell".clone_into(&mut self.fields[1]),
                2 => "limit".clone_into(&mut self.fields[2]),
                _ => {}
            }
        }
    }

    pub(crate) fn type_char(&mut self, character: char) {
        match self.stage {
            Stage::Form => {
                let field = self.field;
                if field == 1 || field == 2 {
                    return;
                }
                let keep = match field {
                    0 => character.is_ascii_alphanumeric() || character == '/',
                    3 | 4 => character.is_ascii_digit() || character == '.',
                    _ => false,
                };
                if keep && self.fields[field].len() < 32 {
                    self.fields[field].push(character.to_ascii_uppercase());
                    self.message = None;
                }
            }
            Stage::Confirm => {
                if character.is_ascii_alphabetic() && self.word.len() < 8 {
                    self.word.push(character.to_ascii_uppercase());
                    self.message = None;
                }
            }
            Stage::CancelId
                if (character.is_ascii_alphanumeric()
                    || matches!(character, '-' | '_' | ':' | '.'))
                    && self.word.len() < 64 =>
            {
                self.word.push(character);
                self.message = None;
            }
            _ => {}
        }
    }

    pub(crate) fn backspace(&mut self) {
        match self.stage {
            Stage::Form if self.field != 1 && self.field != 2 => {
                self.fields[self.field].pop();
            }
            Stage::Confirm | Stage::CancelId => {
                self.word.pop();
            }
            _ => {}
        }
    }

    /// Validates the form and returns the `order.preview` wire parameters.
    pub(crate) fn submit_preview(&mut self) -> Result<Value, String> {
        if self.stage != Stage::Form {
            return Err("not editing the ticket".to_owned());
        }
        let symbol = self.fields[0].trim();
        let qty = self.fields[3].trim();
        let price = self.fields[4].trim();
        if symbol.is_empty() {
            self.fail("symbol is required");
            return Err("symbol is required".to_owned());
        }
        if qty.is_empty() || qty.trim_matches('.').is_empty() {
            self.fail("quantity is required");
            return Err("quantity is required".to_owned());
        }
        if self.fields[2] == "limit" && price.is_empty() {
            self.fail("a limit order needs a price");
            return Err("a limit order needs a price".to_owned());
        }
        let params = json!({
            "book": "manual",
            "symbol": symbol.to_ascii_uppercase(),
            "side": self.fields[1],
            "orderType": self.fields[2],
            "qty": qty,
            "price": if price.is_empty() { Value::Null } else { json!(price) },
            "reduceOnly": false,
        });
        self.stage = Stage::SendingPreview;
        self.message = None;
        Ok(params)
    }

    pub(crate) fn preview_answered(&mut self, answer: ap_api::TicketAnswer) {
        self.stage = Stage::Preview;
        self.answer = Some(answer);
        self.message = None;
    }

    /// Moves an approved preview to the typed-word confirmation.
    pub(crate) fn proceed(&mut self) -> bool {
        if self.stage != Stage::Preview {
            return false;
        }
        if !self.preview_approved() {
            self.fail("this preview was not approved; it cannot be confirmed");
            return false;
        }
        self.stage = Stage::Confirm;
        self.word.clear();
        self.message = None;
        true
    }

    /// Returns the intent id to confirm when `PLACE` was typed.
    pub(crate) fn submit_confirm(&mut self) -> Result<String, String> {
        if self.stage != Stage::Confirm {
            return Err("confirm is only available after an approved preview".to_owned());
        }
        if self.word != CONFIRM_WORD {
            self.fail(format!("type {CONFIRM_WORD} and press Enter"));
            return Err(format!("type {CONFIRM_WORD} and press Enter"));
        }
        let intent = self
            .preview()
            .and_then(|data| data["intentId"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| "the preview carried no intent id".to_owned())?;
        self.stage = Stage::SendingConfirm;
        self.message = None;
        Ok(intent)
    }

    pub(crate) fn confirm_answered(&mut self, answer: ap_api::TicketAnswer) {
        self.stage = Stage::Done;
        self.answer = Some(answer);
        self.message = None;
    }

    pub(crate) fn begin_cancel(&mut self) -> bool {
        if matches!(self.stage, Stage::Form | Stage::Preview) {
            self.stage = Stage::CancelId;
            self.word.clear();
            self.message = None;
            true
        } else {
            false
        }
    }

    /// Returns the order id to cancel, when one was typed.
    pub(crate) fn submit_cancel(&mut self) -> Result<String, String> {
        if self.stage != Stage::CancelId {
            return Err("cancel entry is not open".to_owned());
        }
        let id = self.word.trim().to_owned();
        if id.is_empty() {
            self.fail("type the working order id to cancel");
            return Err("type the working order id to cancel".to_owned());
        }
        self.stage = Stage::SendingCancel;
        self.message = None;
        Ok(id)
    }

    pub(crate) fn cancel_answered(&mut self, answer: ap_api::TicketAnswer) {
        self.stage = Stage::CancelDone;
        self.answer = Some(answer);
        self.message = None;
    }
}

/// Routes every key while the ticket is open; nothing falls through behind it.
#[must_use]
pub fn ticket_action(ticket: &TicketControl, key: KeyEvent) -> Option<Action> {
    if key.kind != KeyEventKind::Press {
        return None;
    }
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Some(Action::Quit);
    }
    match ticket.stage {
        Stage::Closed | Stage::SendingPreview | Stage::SendingConfirm | Stage::SendingCancel => {
            None
        }
        Stage::Done | Stage::CancelDone => match key.code {
            KeyCode::Esc | KeyCode::Enter => Some(Action::OrderTicketClose),
            _ => None,
        },
        Stage::Form => match key.code {
            KeyCode::Esc => Some(Action::OrderTicketClose),
            KeyCode::Enter => Some(Action::OrderTicketSubmit),
            KeyCode::F(2) => Some(Action::OrderTicketCancelMode),
            KeyCode::Up => Some(Action::OrderTicketUp),
            KeyCode::Down => Some(Action::OrderTicketDown),
            KeyCode::Left => Some(Action::OrderTicketLeft),
            KeyCode::Right => Some(Action::OrderTicketRight),
            KeyCode::Backspace => Some(Action::OrderTicketBackspace),
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                Some(Action::OrderTicketInput(c))
            }
            _ => None,
        },
        Stage::Preview => match key.code {
            KeyCode::Esc => Some(Action::OrderTicketClose),
            KeyCode::Enter => Some(Action::OrderTicketProceed),
            KeyCode::F(2) => Some(Action::OrderTicketCancelMode),
            _ => None,
        },
        Stage::Confirm => match key.code {
            KeyCode::Esc => Some(Action::OrderTicketClose),
            KeyCode::Enter => Some(Action::OrderTicketConfirmSubmit),
            KeyCode::Backspace => Some(Action::OrderTicketBackspace),
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                Some(Action::OrderTicketInput(c))
            }
            _ => None,
        },
        Stage::CancelId => match key.code {
            KeyCode::Esc => Some(Action::OrderTicketClose),
            KeyCode::Enter => Some(Action::OrderTicketSubmit),
            KeyCode::Backspace => Some(Action::OrderTicketBackspace),
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                Some(Action::OrderTicketInput(c))
            }
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used)]
    use super::{CONFIRM_WORD, Stage, TicketControl, ticket_action};
    use ap_api::TicketAnswer;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use serde_json::json;

    #[test]
    fn order_ticket_builds_wire_and_needs_the_typed_word() {
        let mut ticket = TicketControl::default();
        ticket.open("BTC/USD");
        ticket.fields[3] = "0.5".to_owned();
        ticket.down();
        ticket.right();
        assert_eq!(ticket.fields()[1], "sell");
        let params = ticket.submit_preview().unwrap();
        assert_eq!(params["book"], "manual");
        assert_eq!(params["side"], "sell");
        assert_eq!(params["orderType"], "market");
        assert_eq!(params["qty"], "0.5");
        assert_eq!(params["price"], serde_json::Value::Null);
        assert_eq!(ticket.stage(), Stage::SendingPreview);

        ticket.preview_answered(TicketAnswer::Done(json!({
            "intentId": "intent-7",
            "approved": true,
            "checks": [{"rule": "max_order_notional", "passed": true, "detail": "ok"}],
        })));
        assert!(ticket.proceed());
        assert_eq!(ticket.stage(), Stage::Confirm);
        assert!(
            ticket.submit_confirm().is_err(),
            "Enter without the word does nothing"
        );
        for c in CONFIRM_WORD.chars() {
            ticket.type_char(c);
        }
        assert_eq!(ticket.submit_confirm().unwrap(), "intent-7");
        assert_eq!(ticket.stage(), Stage::SendingConfirm);
        ticket.confirm_answered(TicketAnswer::Done(json!({"orderId": "ord-1"})));
        assert_eq!(ticket.stage(), Stage::Done);
    }

    #[test]
    fn order_ticket_blocked_preview_never_confirms() {
        let mut ticket = TicketControl::default();
        ticket.open("BTC/USD");
        ticket.submit_preview().unwrap();
        ticket.preview_answered(TicketAnswer::Blocked(json!({
            "intentId": "i",
            "approved": false,
            "blockedReasons": ["limit exceeded"],
        })));
        assert!(ticket.preview().is_some());
        assert!(!ticket.preview_approved());
        assert!(!ticket.proceed());
        assert_eq!(ticket.stage(), Stage::Preview);
        assert!(ticket.message().is_some());
    }

    #[test]
    fn order_ticket_cancel_asks_for_one_working_order() {
        let mut ticket = TicketControl::default();
        ticket.open("BTC/USD");
        assert!(ticket.begin_cancel());
        assert_eq!(ticket.stage(), Stage::CancelId);
        assert!(ticket.submit_cancel().is_err());
        for c in "ord-42".chars() {
            ticket.type_char(c);
        }
        assert_eq!(ticket.submit_cancel().unwrap(), "ord-42");
        assert_eq!(ticket.stage(), Stage::SendingCancel);
        ticket.cancel_answered(TicketAnswer::Done(json!({"orderId": "ord-42"})));
        assert_eq!(ticket.stage(), Stage::CancelDone);
    }

    #[test]
    fn order_ticket_limit_requires_a_price_and_keys_stay_inside() {
        let mut ticket = TicketControl::default();
        ticket.open("BTC/USD");
        ticket.down();
        ticket.right();
        ticket.down();
        ticket.right();
        assert_eq!(ticket.fields()[2], "limit");
        ticket.down();
        ticket.down();
        assert_eq!(ticket.field(), 4);
        assert!(ticket.submit_preview().is_err(), "no limit price");
        assert_eq!(ticket.stage(), Stage::Form);
        assert_eq!(
            ticket_action(
                &ticket,
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)
            ),
            Some(crate::action::Action::OrderTicketInput('q'))
        );
        assert_eq!(
            ticket_action(
                &ticket,
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
            ),
            Some(crate::action::Action::Quit)
        );
    }
}
