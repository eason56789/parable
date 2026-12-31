//! Shared runtime state + the `gcell!` macro used by feature modules for JS-global-like state.
//!
//! Porting rule: a legacy JS `let foo = ...` at top level becomes, in the owning module,
//! ```ignore
//! crate::gcell!(foo: Type = init);
//! // -> foo() / set_foo(v) / with_foo(|f| ...)   (clone-on-read accessors)
//! ```
//! `Rc<RefCell<T>>`-style shared handles are cloned cheaply by these accessors.

use crate::dom;
use crate::util::{vstr, vget};
use serde_json::Value;
use std::cell::RefCell;

/// Declare thread-local state with clone-in / clone-out accessors.
/// `gcell!(name: Type = init)` generates: `name() -> Type`, `set_name(v)`, `with_name(|&mut Type| -> R)`.
#[macro_export]
macro_rules! gcell {
    ($vis:vis $name:ident : $ty:ty = $init:expr) => {
        paste::paste! {
            thread_local! {
                static [<$name:upper>]: std::cell::RefCell<$ty> = std::cell::RefCell::new($init);
            }
            $vis fn [<$name:snake>]() -> $ty {
                [<$name:upper>].with(|c| c.borrow().clone())
            }
            #[allow(dead_code)]
            $vis fn [<set_ $name:snake>](v: $ty) {
                [<$name:upper>].with(|c| *c.borrow_mut() = v);
            }
            #[allow(dead_code)]
            $vis fn [<with_ $name:snake>]<R>(f: impl FnOnce(&mut $ty) -> R) -> R {
                [<$name:upper>].with(|c| f(&mut c.borrow_mut()))
            }
        }
    };
}

thread_local! {
    // active conversation (legacy `conv = {id, title, ...}`)
    static CONV: RefCell<Option<Value>> = const { RefCell::new(None) };
    // sidebar entries (legacy `CONVS`)
    static CONVS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    // a turn is in flight
    static BUSY: RefCell<bool> = const { RefCell::new(false) };
    // conversation generation counter (legacy `convGen`)
    static CONV_GEN: RefCell<u32> = const { RefCell::new(0) };
    // last SSE seq seen (legacy `lastSeq`)
    static LAST_SEQ: RefCell<f64> = const { RefCell::new(0.0) };
    // session id whose events should be ignored (legacy `ignoreSid`)
    static IGNORE_SID: RefCell<String> = RefCell::new(String::new());
    // attachments pending in the composer (legacy `ATTS`)
    static ATTS: RefCell<Vec<Value>> = RefCell::new(Vec::new());
}

pub fn conv() -> Option<Value> {
    CONV.with(|c| c.borrow().clone())
}
pub fn set_conv(v: Option<Value>) {
    CONV.with(|c| *c.borrow_mut() = v);
}
pub fn conv_id() -> String {
    match conv() {
        Some(v) => vstr(&v, "id"),
        None => String::new(),
    }
}
/// Read one field of the active conversation (`conv?.xxx || ''` stringified).
pub fn conv_field(key: &str) -> Value {
    match conv() {
        Some(v) => vget(&v, key),
        None => Value::Null,
    }
}

pub fn convs() -> Vec<Value> {
    CONVS.with(|c| c.borrow().clone())
}
pub fn set_convs(v: Vec<Value>) {
    CONVS.with(|c| *c.borrow_mut() = v);
}

pub fn busy() -> bool {
    BUSY.with(|c| *c.borrow())
}
pub fn set_busy(v: bool) {
    BUSY.with(|c| *c.borrow_mut() = v);
}

/// `const my = ++convGen` — bump and return the new generation.
pub fn bump_gen() -> u32 {
    CONV_GEN.with(|c| {
        let mut g = c.borrow_mut();
        *g += 1;
        *g
    })
}
pub fn gen_now() -> u32 {
    CONV_GEN.with(|c| *c.borrow())
}

pub fn last_seq() -> f64 {
    LAST_SEQ.with(|c| *c.borrow())
}
pub fn set_last_seq(v: f64) {
    LAST_SEQ.with(|c| *c.borrow_mut() = v);
}

pub fn ignore_sid() -> String {
    IGNORE_SID.with(|c| c.borrow().clone())
}
pub fn set_ignore_sid(v: &str) {
    IGNORE_SID.with(|c| *c.borrow_mut() = v.to_string());
}

pub fn atts() -> Vec<Value> {
    ATTS.with(|c| c.borrow().clone())
}
pub fn set_atts(v: Vec<Value>) {
    ATTS.with(|c| *c.borrow_mut() = v);
}

pub const MOBILE_Q: &str = "(max-width:760px),(max-height:520px) and (max-width:1024px)";

/// `mqNarrow.matches` — phone-like viewport (portrait < 760px, or landscape phone).
pub fn is_narrow() -> bool {
    dom::win()
        .match_media(MOBILE_Q)
        .ok()
        .flatten()
        .map(|m| m.matches())
        .unwrap_or(false)
}