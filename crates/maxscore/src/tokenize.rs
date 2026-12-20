//! Borrow the exact bundled FTS5 tokenizer, without querying an FTS index.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, ffi, types::ToSqlOutput};
use std::{
    cell::RefCell,
    ffi::{c_char, c_int, c_void},
    ptr,
};
use tantivy::tokenizer::Token;

pub struct Porter(RefCell<Instance>);

struct Instance {
    tokenizer: ffi::fts5_tokenizer,
    handle: *mut ffi::Fts5Tokenizer,
    _db: Connection,
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: xCreate succeeded and we own this handle until the connection drops.
        unsafe {
            (self.tokenizer.xDelete.unwrap())(self.handle);
        }
    }
}

fn check(code: c_int) -> Result<()> {
    ensure!(code == ffi::SQLITE_OK, "FTS5 tokenizer error {code}");
    Ok(())
}

impl Porter {
    pub fn new() -> Result<Self> {
        let db = Connection::open_in_memory()?;
        let mut api: *mut ffi::fts5_api = ptr::null_mut();
        let arg = ToSqlOutput::Pointer(((&raw mut api).cast(), c"fts5_api_ptr", None));
        db.query_row("SELECT fts5(?)", [arg], |_| Ok(()))?;
        // SAFETY: the API belongs to db, which outlives the tokenizer. SQLite
        // initializes the vtable and context synchronously on successful lookup.
        unsafe {
            let find = api
                .as_ref()
                .context("FTS5 missing")?
                .xFindTokenizer
                .context("no xFindTokenizer")?;
            let mut tokenizer = std::mem::MaybeUninit::uninit();
            let mut ctx = ptr::null_mut();
            check(find(
                api,
                c"porter".as_ptr(),
                &mut ctx,
                tokenizer.as_mut_ptr(),
            ))?;
            let tokenizer = tokenizer.assume_init();
            ensure!(
                tokenizer.xDelete.is_some() && tokenizer.xTokenize.is_some(),
                "incomplete tokenizer"
            );
            let mut handle = ptr::null_mut();
            let mut name = c"unicode61".as_ptr();
            check(tokenizer.xCreate.context("no xCreate")?(
                ctx,
                &mut name,
                1,
                &mut handle,
            ))?;
            ensure!(!handle.is_null(), "null tokenizer");
            Ok(Self(RefCell::new(Instance {
                tokenizer,
                handle,
                _db: db,
            })))
        }
    }

    pub fn tokens(&self, text: &str, query: bool) -> Result<Vec<Token>> {
        let mut out = Vec::<Token>::new();
        let instance = self.0.borrow_mut();
        let mode = if query {
            ffi::FTS5_TOKENIZE_QUERY
        } else {
            ffi::FTS5_TOKENIZE_DOCUMENT
        };
        // SAFETY: SQLite calls emit synchronously, with exclusive access to
        // out. The input and tokenizer are alive for the entire call.
        unsafe {
            check(instance.tokenizer.xTokenize.unwrap()(
                instance.handle,
                (&raw mut out).cast(),
                mode,
                text.as_ptr().cast(),
                text.len().try_into()?,
                Some(emit),
            ))?;
        }
        Ok(out)
    }
}

unsafe extern "C" fn emit(
    ctx: *mut c_void,
    _: c_int,
    data: *const c_char,
    len: c_int,
    start: c_int,
    end: c_int,
) -> c_int {
    // SAFETY: xTokenize supplies a valid token until this callback returns.
    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len as usize) };
    // SQLite 3.54.1 caps both indexed and query terms at FTS5_MAX_TOKEN_SIZE.
    // A partial UTF-8 codepoint cannot be represented by a Tantivy Token.
    const FTS5_MAX_TOKEN_SIZE: usize = 32768;
    let bytes = &bytes[..bytes.len().min(FTS5_MAX_TOKEN_SIZE)];
    let Ok(text) = std::str::from_utf8(bytes) else {
        return ffi::SQLITE_ERROR;
    };
    if text.len() > tantivy::tokenizer::MAX_TOKEN_LEN {
        return ffi::SQLITE_TOOBIG;
    }
    let out = unsafe { &mut *ctx.cast::<Vec<Token>>() };
    out.push(Token {
        offset_from: start as usize,
        offset_to: end as usize,
        position: out.len(),
        text: text.to_owned(),
        position_length: 1,
    });
    ffi::SQLITE_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_tokens_follow_bundled_sqlite_limit() -> Result<()> {
        let tokenizer = Porter::new()?;
        let text = "a".repeat(34_000);
        for is_query in [false, true] {
            let out = tokenizer.tokens(&text, is_query)?;
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].text.len(), 32768);
        }
        Ok(())
    }
}
