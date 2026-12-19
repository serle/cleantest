//! The feed in a process of its own, stopped and killed while it writes.

use cleantest::{ChildOutcome, prelude::*};
use desk::{Board, points};
use worldports::Signal;

/// The feed's process: it opens the board and writes one quote.
#[verb]
fn write_one_quote(w: SimWorld) {
    let board = Board::open(&w).expect("the desk made the board");
    board.publish(1240, 1250);
}

#[test]
fn a_reader_is_told_of_a_quote_half_written() {
    let w = SimWorld::new();
    let board = Board::create(&w).expect("a page");
    let feed = w.child("feed").park_at(points::HALF).spawn(write_one_quote);
    expect(&board.read()).none();
    feed.release();
    feed.wait();
    expect(&board.read()).eq(Some((1240, 1250)));
}

#[test]
fn a_feed_killed_half_way_leaves_no_wrong_quote() {
    let w = SimWorld::new();
    let board = Board::create(&w).expect("a page");
    let feed = w.child("feed").kill_at(points::HALF, 1).spawn(write_one_quote);
    expect(&feed.wait()).eq(ChildOutcome::Signalled(Signal::KILL));
    expect(&board.read()).none();
}

#[test]
fn whatever_the_order_and_wherever_the_feed_dies_a_quote_is_whole_or_none() {
    SimWorld::each_seed(500, |w| {
        let board = Board::create(&w).expect("a page");
        let feed = w.child("feed").kill_anywhere().spawn(write_one_quote);
        let seen = board.read();
        expect(&seen).is("{ $any_of: [~, [0, 0], [1240, 1250]] }");
        feed.wait();
        let left = board.read();
        expect(&left).is("{ $any_of: [~, [0, 0], [1240, 1250]] }");
    });
}
