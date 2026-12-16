#![cfg(feature = "blackboard-serde")]

//! Regression tests for untrusted checkpoint metadata.

use playact::prelude::*;

static WATCHED: Key<u32> = Key::new("audit.round2.checkpoint.watched");

fn codec() -> BlackboardCodec {
    let mut codec = BlackboardCodec::new();
    codec.register(&WATCHED).expect("register watched key");
    codec
}

#[test]
fn checkpoint_rejects_version_metadata_that_cannot_increment_safely() {
    let codec = codec();
    let mut board = Blackboard::new();
    board.set(&WATCHED, 1_u32);
    let before_version = board.key_version(&WATCHED);
    let name = WATCHED.name();
    let max = u64::MAX;

    let payloads = [
        format!(
            r#"{{"version":2,"values":{{"{name}":1}},"versions":{{"{name}":{max}}},"revision":0,"clear_revision":0}}"#
        ),
        format!(r#"{{"version":2,"values":{{}},"revision":{max},"clear_revision":0}}"#),
        format!(r#"{{"version":2,"values":{{}},"revision":0,"clear_revision":{max}}}"#),
    ];
    for payload in payloads {
        let error = codec
            .decode(&mut board, payload.as_bytes())
            .expect_err("unbounded version metadata must be rejected");
        let _ = error;
        assert_eq!(board.get(&WATCHED), Some(&1));
        assert_eq!(board.key_version(&WATCHED), before_version);
    }

    let valid = format!(
        r#"{{"version":2,"values":{{"{name}":7}},"versions":{{"{name}":3}},"revision":3,"clear_revision":0}}"#
    );
    codec
        .decode(&mut board, valid.as_bytes())
        .expect("ordinary metadata must decode");
    assert_eq!(board.get(&WATCHED), Some(&7));
    assert_eq!(board.key_version(&WATCHED), 3);
    board.set(&WATCHED, 8);
    assert_eq!(board.key_version(&WATCHED), 4);
}
