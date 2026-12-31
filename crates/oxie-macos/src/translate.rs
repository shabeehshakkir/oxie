//! Translation with the languages of macOS, through the small Swift library
//! `swift/OxieTranslate.swift`. Nothing leaves the Mac.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use dispatch2::DispatchQueue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The language that is translated into, as none was given.
    Picked(String),
    /// One of the texts.
    Text(usize, String),
    Done,
    /// It is in that language already. Names it.
    Same(String),
    /// macOS has to download the languages first.
    NotInstalled,
    Unsupported,
    /// Names the language of the text, which is the only one the user has.
    NoTarget(String),
    Failed(String),
}

type TranslatedFn = extern "C" fn(u64, i32, i32, *const c_char);

struct Helper {
    languages: extern "C" fn(u64, TranslatedFn),
    translate: extern "C" fn(u64, *const c_char, *const *const c_char, i32, TranslatedFn),
    stop: extern "C" fn(u64),
}

fn helper() -> Option<&'static Helper> {
    static HELPER: OnceLock<Option<Helper>> = OnceLock::new();
    let load = || {
        let find = crate::ask::find;
        // SAFETY: The functions have these types.
        unsafe {
            Some(Helper {
                languages: std::mem::transmute::<*mut libc::c_void, extern "C" fn(u64, TranslatedFn)>(find(
                    c"oxie_translate_languages",
                )?),
                translate: std::mem::transmute::<
                    *mut libc::c_void,
                    extern "C" fn(u64, *const c_char, *const *const c_char, i32, TranslatedFn),
                >(find(c"oxie_translate")?),
                stop: std::mem::transmute::<*mut libc::c_void, extern "C" fn(u64)>(find(c"oxie_translate_stop")?),
            })
        }
    };
    HELPER.get_or_init(load).as_ref()
}

type Listener = Rc<dyn Fn(i32, usize, String)>;
thread_local! {
    static LISTENERS: RefCell<HashMap<u64, Listener>> = RefCell::default();
}
static TURN: AtomicU64 = AtomicU64::new(0);

/// A translation that is being made. It stops when this is dropped.
pub struct Job(u64);

impl Drop for Job {
    fn drop(&mut self) {
        // This may be the last thing that happens on the thread.
        let heard = LISTENERS.try_with(|l| l.borrow_mut().remove(&self.0)).ok().flatten();
        if let (Some(_), Some(helper)) = (heard, helper()) {
            (helper.stop)(self.0);
        }
    }
}

fn listen(listener: Listener) -> u64 {
    let turn = TURN.fetch_add(1, Ordering::Relaxed) + 1;
    LISTENERS.with_borrow_mut(|l| l.insert(turn, listener));
    turn
}

/// Hear the languages there are, each with its code and its name, on the main thread.
pub fn languages(then: impl Fn(Vec<(String, String)>) + 'static) {
    let Some(helper) = helper() else { return };
    let turn = listen(Rc::new(move |_, _, text: String| then(read_languages(&text))));
    (helper.languages)(turn, heard);
}

fn read_languages(text: &str) -> Vec<(String, String)> {
    let mut all: Vec<_> =
        text.lines().filter_map(|l| l.split_once('\t')).map(|(id, name)| (id.to_string(), name.to_string())).collect();
    all.sort_by_key(|l| l.1.to_lowercase());
    all
}

/// Translate `texts` one after the other. An empty `to` picks a language of the user.
pub fn start(texts: &[String], to: &str, listener: impl Fn(Reply) + 'static) -> Option<Job> {
    let helper = helper()?;
    let plain = |s: &str| CString::new(s.replace('\0', " ")).unwrap_or_default();
    let texts: Vec<CString> = texts.iter().map(|t| plain(t)).collect();
    let list: Vec<*const c_char> = texts.iter().map(|t| t.as_ptr()).collect();
    let turn = listen(Rc::new(move |kind, at, text| {
        listener(match kind {
            0 => Reply::Text(at, text),
            1 => Reply::Done,
            2 => Reply::Picked(text),
            3 => Reply::Same(text),
            4 => Reply::NotInstalled,
            5 => Reply::Unsupported,
            6 => Reply::NoTarget(text),
            _ => Reply::Failed(text),
        });
    }));
    // Swift copies all of them before it returns.
    (helper.translate)(turn, plain(to).as_ptr(), list.as_ptr(), list.len() as i32, heard);
    Some(Job(turn))
}

extern "C" fn heard(turn: u64, kind: i32, at: i32, text: *const c_char) {
    // SAFETY: Swift hands over a string that lives until this returns.
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned();
    DispatchQueue::main().exec_async(move || {
        let listener = LISTENERS.with_borrow_mut(|l| {
            let goes_on = matches!(kind, 0 | 2);
            if goes_on { l.get(&turn).cloned() } else { l.remove(&turn) }
        });
        if let Some(listener) = listener {
            listener(kind, at.max(0) as usize, text);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_are_listed_by_name() {
        let all = read_languages("nl\tDutch\nar-AE\tArabic\nbroken\nzh-TW\tChinese, Traditional");
        let names: Vec<_> = all.iter().map(|l| l.1.as_str()).collect();
        assert_eq!(names, ["Arabic", "Chinese, Traditional", "Dutch"]);
        assert_eq!(all[2].0, "nl");
    }
}
