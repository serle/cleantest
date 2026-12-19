//! The programs at the edges of their inputs: a reading out of order, a zero window, a file that
//! holds no number or no strike, a line down for long, prices at the top of `u64` and a range
//! past a block's end. Each is refused or handled, never a panic or a wrong answer.
use core::{ops::Range, time::Duration};

use cleantest::prelude::*;
use programs::{
    block::{AllocError, Anon, Block, Cpu, Primed},
    feed::AnyFeed,
    limits::Limits,
    quote::QuoteRow,
    reconnect::Reconnect,
    sensors::{Debounce, DebounceError, Reading},
};
use worldports::prelude::*;

#[test]
fn a_reading_older_than_the_last_alarm_is_suppressed() {
    let mut filter = Debounce::builder().window_ms(50).build().expect("a window of 50 ms");
    expect(&filter.offer(Reading { at: 1000, celsius: 72.0 })).eq(Some(1000_u64));
    expect(&filter.offer(Reading { at: 500, celsius: 72.5 })).eq(None::<u64>);
    expect(&filter.suppressed()).eq(1);
}

#[test]
fn a_zero_window_is_refused_with_its_variant() {
    expect(&Debounce::builder().window_ms(0).build().map(drop)).eq(Err::<(), _>(DebounceError::ZeroWindow));
}

#[test]
fn a_limits_file_holding_no_number_refuses_the_start() {
    let f = Limits::scenario(
        r#"
        world:
          env: { DESK_REGION: us-east }
          fs: { files: { /etc/desk/limits.txt: "fifty" } }
        sut: { file: /etc/desk/limits.txt }
        steps:
          - raise: 10
        "#,
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("refused with Unparseable");
}

#[test]
fn a_strikes_line_that_is_no_strike_is_refused_and_the_feed_stays_idle() {
    AnyFeed::scenario(
        r#"
        world:
          env: { FEED_HOST: quotes.example }
          fs: { files: { /etc/desk/strikes.txt: "5000\n50x0\n" } }
        sut: { strikes: /etc/desk/strikes.txt }
        steps:
          - open:
            expect_error: { BadStrike: { line: 2 } }
        expect: { state: Idle, host: null, allowed: [], watching: [] }
        "#,
    )
    .run();
}

#[test]
fn the_backoff_stops_doubling_at_a_minute() {
    let w = SimWorld::new();
    let clock = w.clock();
    let dialer = Reconnect::in_world(w, Duration::from_secs(1));
    let worker = {
        let dialer = dialer.clone();
        let mut up = 0;
        clock.spawn(move || {
            dialer.run(|| {
                up += 1;
                up == 9
            })
        })
    };

    // Waits of 1, 2, 4, 8, 16 and 32 s put the seventh try at 63 s; the next wait is capped at
    // 60 s, not 64 s, so the eighth try is at 123 s.
    clock.advance(Duration::from_secs(122));
    expect(&dialer.tries()).eq(7);
    clock.advance(Duration::from_secs(1));
    expect(&dialer.tries()).eq(8);
    clock.advance(Duration::from_secs(60));
    expect(&worker.join()).eq(9);
}

#[test]
fn the_mid_of_prices_near_the_top_of_u64_does_not_overflow() {
    let s = Scenario::from_yaml(
        r"
        types:
          row: { strike: 5000, right: Call, bid_cents: 18446744073709551613, ask_cents: 18446744073709551615 }
        checks:
          mid_cents: 18446744073709551614
        ",
    );
    let row: QuoteRow = s.build_pod("row");
    s.check("mid_cents", &row.mid_cents());
}

#[test]
fn an_address_past_the_blocks_end_is_out_of_range() {
    let block = Block::<Anon, Primed>::stage_zeroed(4096).expect("a page of anonymous memory").publish();
    expect(&block.address::<Cpu>(0..8192)).eq(Err::<u64, _>(AllocError::OutOfRange { start: 0, end: 8192, len: 4096 }));
    expect(&block.address::<Cpu>(Range { start: 64, end: 0 })).eq(Err::<u64, _>(AllocError::OutOfRange { start: 64, end: 0, len: 4096 }));
}
