# Faults between machines

A feed can fail in more ways than by a crash. Its network is cut, its machine stands still for a
second, or the power goes. Each looks different to the desk that reads from it, and most of them look
like nothing at all. This page does all four to the feed of [Several machines](14-several-machines.md), and
then looks at what is left on a disk.

## What the other side sees

<!-- diagram -->
```text
   the feed is killed          feed ─── "this connection is closed" ──► desk
                               its kernel is alive and says so

   it is cut off               feed ─── chain ───╳                      desk
                               it sends, and nothing arrives

   it stands still             feed ◄── "I have your bytes" ──► desk
                               its kernel answers, its program does not

   it has no power             feed      (nothing)                      desk
```

| The feed | `recv` at the desk | The feed itself |
|---|---|---|
| is killed | answers 0 or an error, at once | is gone; the machine goes on |
| is cut off | waits for ever, unless it has a deadline | goes on sending, and has no idea |
| stands still | waits until the feed wakes | wakes and goes on, as if no time had passed |
| loses its power | waits for ever, unless it has a deadline | is gone, with its memory and what it had not synced |

Only the first one is announced. A desk that waits for an error finds that one and hangs in the others.

## A desk that moves to the standby

This subscriber reads until the chain is whole, and calls the next feed when a chain does not come:

<!-- file: tests/runner/fixtures/desk/src/chain.rs lines 67-77 -->
```rust
    /// Waits for the next chain, and calls the next feed for as long as none comes.
    pub fn next_chain(&mut self) -> Chain {
        loop {
            if let Ok(chain) = self.read() {
                return chain;
            }
            self.line = None;
            self.at = (self.at + 1) % self.feeds.len();
            self.world.clock().sleep_by(self.world.clock().now() + Duration::from_millis(1));
        }
    }
```

<!-- file: tests/runner/fixtures/desk/src/chain.rs lines 78-93 -->
```rust
    fn read(&mut self) -> io::Result<Chain> {
        let (net, until) = (self.world.net(), self.world.clock().now() + self.patience);
        if self.line.is_none() {
            self.line = net.tcp_connect_by(self.feeds[self.at], &[], until)?;
        }
        let line = self.line.as_ref().ok_or(io::ErrorKind::TimedOut)?;
        let (mut bytes, mut have) = ([0; SIZE], 0);
        while have < SIZE {
            match net.recv_by(line, &mut bytes[have..], until)? {
                Some(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Some(n) => have += n,
                None => return Err(io::ErrorKind::TimedOut.into()),
            }
        }
        Ok(decoded(&bytes))
    }
```

Every wait in it has the deadline `until`. The test starts both feeds and the desk, and lets the desk read
a few chains:

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 50-70 -->
```rust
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
```

## Kill it, or cut it off

`kill` is a `SIGKILL`: no `Drop` of the program runs.

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 73-79 -->
```rust
fn a_killed_feed_is_replaced() {
    Cluster::from_yaml(TRIO).each_seed(|c| {
        let (feed, desk) = start_all(&c);
        feed.kill();
        desk.wait();
    });
}
```

`partition` cuts the machines it names off from all others, on every link and both ways.
`c.heal_partition(&["feed"])` joins them again. What was lost stays lost.

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 82-88 -->
```rust
fn a_feed_that_is_cut_off_is_replaced_too() {
    Cluster::from_yaml(TRIO).each_seed(|c| {
        let (_, desk) = start_all(&c);
        c.partition(&["feed"]);
        desk.wait();
    });
}
```

Give `recv_by` the deadline `Timestamp::MAX` in place of `until`, and the first test still passes. The
second one finds the desk that waits for ever: the run ends as a deadlock. So do the two tests below.

## Let it stand still

A machine can stop for a while and go on: its programs are swapped out, a debugger holds them,
its host has no processor to spare. No program of it has a turn meanwhile. Its clock, its kernel and its
cards go on: they receive, and acknowledge what they receive.

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 90-95 -->
```rust
/// A new program of the desk calls the feed, and gets its chain.
fn feed_serves(c: &SimCluster) {
    let feed = c.machine("feed").at(7000);
    let late = c.start("desk", "late", move |w| Subscriber::new(&w, &[feed], 30 * MS).next_chain()[0]);
    expect(&late.value()).is("1240");
}
```

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 98-106 -->
```rust
fn so_is_a_feed_that_stands_still() {
    Cluster::from_yaml(TRIO).each_seed(|c| {
        let (_, desk) = start_all(&c);
        c.pause("feed", Some(100 * MS));
        desk.wait();
        c.sleep(100 * MS);
        feed_serves(&c);
    });
}
```

`c.pause("feed", None)` lasts until `c.resume("feed")`.

The danger is in the waking. The machine still believes what it believed before: that it is the leader,
that its lease holds. A program of yours that takes turns with another should be tested with a pause
longer than the lease.

## Take its power

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 109-118 -->
```rust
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
```

- At `power_off` its programs are gone, and its memory with them. Nobody is told. With
  `PowerOff { carrier_lost: true }` the card at the other end of a cable sees the line go dark.
- `boot` gives the machine a second life: empty memory, a clock that counts from 0, new process numbers,
  and the same disk. No program starts by itself. The test starts them, under the same names.
- A peer that still holds a connection to the first life learns of it when it sends: the new kernel knows
  no such connection and resets it.
- `c.shut_down("feed")` is the orderly way. Its programs are killed, their connections are closed, its
  files are written to the disk, and then it is off.

`power_off`, `shut_down` and `boot` are for the test's thread. A program that calls one panics.

## What is on the disk

Linux keeps what a program writes in memory first, and brings it to the disk later. A *sync* waits until
it is there. After a power cut the disk has what was synced.

`QuoteFile::save` of [Faults](09-faults.md) writes a file beside the old one and renames it over the old
one. A killed program leaves a whole quote behind at every step. Does a dead machine?

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 120-125 -->
```rust
/// One machine, with the last quote on its disk.
const DISK: &str = "
cluster:
  machines: { desk: { fs: { files: { /desk/quote: '4800' } } } }
  threads: { seeds: 50 }
";
```

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 127-134 -->
```rust
/// Saves two quotes, and makes the first one durable.
fn save_two(w: &SimWorld) -> io::Result<()> {
    let (quote, fs) = (QuoteFile::new(w.clone()), w.fs());
    quote.save("4810")?;
    fs.sync_all(&fs.open("/desk/quote", OpenOptions::new().read(true))?)?;
    fs.sync_all(&fs.open_dir("/desk")?)?;
    quote.save("4820")
}
```

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 137-145 -->
```rust
fn a_disk_keeps_what_was_synced() {
    Cluster::from_yaml(DISK).each_seed(|c| {
        c.start("desk", "main", |w| save_two(&w)).wait();
        c.power_off("desk", PowerOff::default());
        c.boot("desk");
        let saved = c.start("desk", "main", |w| QuoteFile::new(w).last());
        expect(&saved.value()).is("Ok: '4810'");
    });
}
```

The quote is whole, and it is the wrong one. `save` answered `Ok` for 4820, and 4820 is gone. To keep a
quote, sync the file, for its bytes, and then the folder, for its name.

## All the calls

| Call | Does |
|---|---|
| `program.kill()` | kills one program |
| `c.partition(&[..])`, `c.heal_partition(&[..])` | cuts machines off from all others; joins them again |
| `c.pause(machine, time)`, `c.resume(machine)` | lets its programs stand still; lets them go on |
| `c.power_off(machine, how)`, `c.shut_down(machine)`, `c.boot(machine)` | no goodbye; an orderly end; another life |
| `c.links()` | one link: `cut`, `cut_one_way`, `heal`, `set_carrier`, `traffic`, as in [Network links](12-network-links.md) |
| `c.step_wall(machine, by)` | steps its date |

All of them happen at an instant of the run, so the replay of a failed run repeats them.

## The limits that matter

- **A dead socket cannot call again.** On Linux a socket whose connection was reset may `connect` a
  second time. Here that answers `EISCONN` once the connection had been up. Open a new socket, as
  `Subscriber` does. A socket whose call was *refused* may call again.
- **A disk keeps the least it may.** A real one may have written more than was synced. The simulated one
  never has, since a program may not count on it. `host: { crash: { torn: true } }` keeps a part of each
  file's last write.

## Next

[Your own types](16-your-own-types.md): what a type needs so that tests can drive it and compare it.
