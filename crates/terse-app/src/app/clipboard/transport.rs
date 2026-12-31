//! Integrity boundary for the Portico text queue. Check the raw delivery
//! before CRLF normalization, trimming or interpreting a path.
//!
//! Portico 0.0.2 reserves one byte in a 1 MiB buffer for NUL.
//! When a scalar straddles that limit the queue also drops up to three
//! continuation bytes' worth of capacity. The host does not send an overflow
//! flag. All four possible prefix lengths are indistinguishable from complete
//! messages. Retire this guard when the transport reports completeness.
const QUEUE_BYTES: usize = 1024 * 1024;
const FIRST_AMBIGUOUS: usize = QUEUE_BYTES - 4;

pub(super) fn request_text(frame: &mut portico_app::Frame) {
    // A previous reply can arrive after timeout, even while probing for an
    // image. Drain it before requesting text. The host may reply synchronously.
    let _ = frame.take_paste();
    frame.request_paste();
}

pub(crate) fn validate(text: &str) -> Result<(), &'static str> {
    if text.len() >= FIRST_AMBIGUOUS {
        return Err(
            "Clipboard text may exceed the paste limit. The note is unchanged. Try smaller sections.",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use portico_ui::{Input, Ui};

    #[test]
    fn host_queue_never_admits_a_truncated_utf8_prefix() {
        let mut ui = Ui::headless().unwrap();
        let mut round_trip = |payload: &str| {
            ui.paste(payload);
            let mut result = None;
            ui.frame(&Input::new((640., 480.), 0.016), |frame| {
                result = frame.take_paste();
            });
            result.unwrap()
        };
        let safe = "z".repeat(FIRST_AMBIGUOUS - 1);
        let delivered = round_trip(&safe);
        assert_eq!(delivered, safe);
        assert!(validate(&delivered).is_ok());
        for scalar in ['z', 'é', '甲', '🌱'] {
            let prefix = "a".repeat(QUEUE_BYTES - scalar.len_utf8());
            let payload = format!("{prefix}{scalar}end");
            let delivered = round_trip(&payload);
            assert_eq!(delivered, prefix);
            assert!(validate(&delivered).is_err());
        }
    }
}
