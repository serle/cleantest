//! A feed, its standby and a desk, each on a machine of its own.

use std::{io, time::Duration};

use cleantest::{
    prelude::*,
    several::{Cluster, PowerOff, Program, SimCluster},
};
use desk::{HastySubscriber, QuoteFile, Receiver, Sender, Subscriber, serve};
use worldports::{OpenOptions, prelude::*};

const MS: Duration = Duration::from_millis(1);
/// What the two feeds bid, so that a test can tell them apart.
const FEED: u32 = 1240;
const STANDBY: u32 = 1235;

/// Three machines on one switch.
const TRIO: &str = "
cluster:
  machines: { feed: {}, standby: {}, desk: {} }
  links: [ { switch: [feed, standby, desk], latency: [5us, 50us] } ]
  threads: { seeds: 50 }
";

/// Starts the feed on `machine`, whose chains bid `bid`, and waits until it listens.
fn start_feed(c: &SimCluster, machine: &str, bid: u32) -> Program {
    let own = c.machine(machine).at(7000);
    let feed = c.start(machine, "main", move |w| serve(&w, own, &[bid; _]));
    c.wait_until_listening(own, 5 * MS);
    feed
}

#[ignore = "fails on purpose: its report is shown in the guide"]
#[test]
fn the_desk_reads_whole_chains() {
    Cluster::from_yaml(TRIO).each_seed(|c| {
        start_feed(&c, "feed", FEED);
        let feed = c.machine("feed").at(7000);
        let desk = c.start("desk", "main", move |w| {
            let line = HastySubscriber::new(&w, feed).expect("connected");
            for _ in 0..5 {
                let chain = line.next_chain().expect("a chain");
                expect(&chain[999]).eq(FEED);
            }
        });
        desk.wait();
    });
}

/// Starts both feeds and the desk's program, which reads 20 chains, is never without one for long,
/// and ends at the standby. Returns when the desk has read a few, with the feed and the desk.
fn start_all(c: &SimCluster) -> (Program, Program) {
    let feed = start_feed(c, "feed", FEED);
    start_feed(c, "standby", STANDBY);
    let feeds = ["feed", "standby"].map(|m| c.machine(m).at(7000));
    let desk = c.start("desk", "main", move |w| {
        let mut line = Subscriber::new(&w, &feeds, 30 * MS);
        let mut bids = Vec::new();
        for _ in 0..20 {
            let asked = w.clock().now();
            let chain = line.next_chain();
            expect(&(w.clock().now() - asked)).lt(35 * MS);
            expect(&chain[999]).eq(chain[0]);
            bids.push(chain[0]);
        }
        expect(&(bids[0], bids[19])).eq((FEED, STANDBY));
    });
    c.sleep(55 * MS);
    (feed, desk)
}

#[test]
fn a_killed_feed_is_replaced() {
    Cluster::from_yaml(TRIO).each_seed(|c| {
        let (feed, desk) = start_all(&c);
        feed.kill();
        desk.wait();
    });
}

#[test]
fn a_feed_that_is_cut_off_is_replaced_too() {
    Cluster::from_yaml(TRIO).each_seed(|c| {
        let (_, desk) = start_all(&c);
        c.partition(&["feed"]);
        desk.wait();
    });
}

/// A new program of the desk calls the feed, and gets its chain.
fn feed_serves(c: &SimCluster) {
    let feed = c.machine("feed").at(7000);
    let late = c.start("desk", "late", move |w| Subscriber::new(&w, &[feed], 30 * MS).next_chain()[0]);
    expect(&late.value()).is("1240");
}

#[test]
fn so_is_a_feed_that_stands_still() {
    Cluster::from_yaml(TRIO).each_seed(|c| {
        let (_, desk) = start_all(&c);
        c.pause("feed", Some(100 * MS));
        desk.wait();
        c.sleep(100 * MS);
        feed_serves(&c);
    });
}

#[test]
fn and_one_without_power_which_has_a_second_life() {
    Cluster::from_yaml(TRIO).each_seed(|c| {
        let (_, desk) = start_all(&c);
        c.power_off("feed", PowerOff::default());
        desk.wait();
        c.boot("feed");
        start_feed(&c, "feed", FEED);
        feed_serves(&c);
    });
}

/// One machine, with the last quote on its disk.
const DISK: &str = "
cluster:
  machines: { desk: { fs: { files: { /desk/quote: '4800' } } } }
  threads: { seeds: 50 }
";

/// Saves two quotes, and makes the first one durable.
fn save_two(w: &SimWorld) -> io::Result<()> {
    let (quote, fs) = (QuoteFile::new(w.clone()), w.fs());
    quote.save("4810")?;
    fs.sync_all(&fs.open("/desk/quote", OpenOptions::new().read(true))?)?;
    fs.sync_all(&fs.open_dir("/desk")?)?;
    quote.save("4820")
}

#[test]
fn a_disk_keeps_what_was_synced() {
    Cluster::from_yaml(DISK).each_seed(|c| {
        c.start("desk", "main", |w| save_two(&w)).wait();
        c.power_off("desk", PowerOff::default());
        c.boot("desk");
        let saved = c.start("desk", "main", |w| QuoteFile::new(w).last());
        expect(&saved.value()).is("Ok: '4810'");
    });
}

#[test]
fn the_desk_counts_the_datagrams_that_are_lost() {
    let lossy = Cluster::from_yaml(TRIO).set("cluster.links[0].datagram.loss", "10%");
    lossy.each_seed(|c| {
        let [feed, desk] = ["feed", "desk"].map(|m| c.machine(m).at(7000));
        let hears = c.start("desk", "main", move |w| {
            let heard = Receiver::new(&w, desk).expect("bound").listen_for(50 * MS).expect("heard");
            // The last ones may be lost too, and no later number tells of them.
            expect(&(heard.came + heard.missed)).le(20);
            expect(&heard.price).eq(1240 + heard.came + heard.missed - 1);
        });
        c.wait_until_listening(desk, 5 * MS);
        c.start("feed", "main", move |w| {
            let mut feed = Sender::new(&w, feed, desk)?;
            (1240..1260).try_for_each(|price| feed.send(price))
        });
        hears.wait();
    });
}

/// As [`TRIO`], with a feed whose date is 300 ms ahead and whose clock is up to 100 ppm off.
const BAD_CLOCK: &str = "
cluster:
  machines:
    feed: { clock: { drift: [-100ppm, 100ppm], wall: { offset: { ahead: 300ms } } } }
    desk: {}
  links: [ { cable: [feed, desk] } ]
  threads: { seeds: 50 }
";

#[test]
fn two_clocks_never_agree() {
    Cluster::from_yaml(BAD_CLOCK).each_seed(|c| {
        let [feed, desk] = ["feed", "desk"].map(|m| c.machine(m).world().clock());
        let began = (feed.now(), desk.now());
        c.sleep(Duration::from_secs(10));
        let passed = (feed.now() - began.0, desk.now() - began.1);
        expect(&passed.0.abs_diff(passed.1)).le(MS);
        let dates = feed.wall_now().saturating_since(desk.wall_now());
        expect(&dates.abs_diff(300 * MS)).le(MS);
    });
}
