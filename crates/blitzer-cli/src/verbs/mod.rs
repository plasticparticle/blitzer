pub mod cam;
pub mod capture;
pub mod config;
pub mod daemon;
pub mod edit;
pub mod history;
pub mod misc;
pub mod ocr;
pub mod pin;
pub mod record;
pub mod scroll;
pub mod trim;

use blitzer_core::history::{HistoryDb, NewEntry};

/// Adds a finished capture/recording to history if enabled. Errors are
/// logged, never fatal.
pub fn record_history(ctx: &crate::Ctx, entry: NewEntry) -> Option<i64> {
    if !ctx.cfg.history.enabled {
        return None;
    }
    match HistoryDb::open_default() {
        Ok(db) => match db.add(&entry, ctx.cfg.history.thumbnails, ctx.cfg.history.thumb_size) {
            Ok(id) => {
                let _ = db.prune(ctx.cfg.history.max_entries);
                Some(id)
            }
            Err(e) => {
                log::warn!("history add: {e}");
                None
            }
        },
        Err(e) => {
            log::warn!("history open: {e}");
            None
        }
    }
}
