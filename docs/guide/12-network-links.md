# Network links

A test on one machine usually sends over the *loopback*, which never loses, delays or reorders
anything. The network does all three. This page puts a cable between two ports of a simulated machine,
and cuts it.

## Two ports and a cable

<!-- diagram -->
```text
                      one simulated machine
   ┌──────────────────────────────────────────────────────────┐
   │   Sender                                   Receiver      │
   │   10.0.0.1:7000                            10.0.0.2:7000 │
   │      │                                          ▲        │
   │   ┌──▼────┐                                ┌────┴──┐     │
   │   │ feed0 │                                │ desk0 │     │
   └───┴──┬────┴────────────────────────────────┴───▲───┴─────┘
          │                                         │
          └───────────── cable, 5 to 20 us ─────────┘
                         loses, delays, reorders, is cut
```

<!-- file: tests/runner/fixtures/desk/tests/links.rs lines 8-18 -->
```rust
const CABLE: &str = "
world:
  threads: { seeds: 200 }
  host:
    own_addresses: over_links
    devices:
      - nic: { ports: [ { name: feed0, address: 10.0.0.1/24 }, { name: desk0, address: 10.0.0.2/24 } ] }
  links:
    - cable: [feed0, desk0]
      latency: [5us, 20us]
";
```

- `nic:` is a network card with two *ports*. Each has a name and an address.
- `cable:` joins two ends. `switch: [a, b, c]` joins more. An end has one link.
- `latency: [5us, 20us]` is how long a datagram travels: drawn from the seed, for each one.
- `own_addresses: over_links` sends what goes from one address of this machine to the other out over
  the cable. Without it the kernel keeps such traffic inside, as a real one does, and the cable is
  never used.
- `threads: { seeds: 200 }` runs the test under 200 seeds ([Finding races](10-finding-races.md)).

## The program

A feed sends quotes, each with a number. The receiver counts the numbers that never came:

<!-- file: tests/runner/fixtures/desk/src/feed.rs lines 34-46 -->
```rust
    /// Sends a price in cents, with the next number.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn send(&mut self, price: u32) -> io::Result<()> {
        let mut datagram = [0; 8];
        datagram[..4].copy_from_slice(&self.next.to_le_bytes());
        datagram[4..].copy_from_slice(&price.to_le_bytes());
        self.world.net().send_to(&self.socket, &datagram, self.to)?;
        self.next += 1;
        Ok(())
    }
```

<!-- file: tests/runner/fixtures/desk/src/feed.rs lines 77-100 -->
```rust
    /// Listens for `time`, and says what was heard.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn listen_for(&self, time: Duration) -> io::Result<Heard> {
        let until = self.world.clock().now() + time;
        let (mut heard, mut highest) = (Heard::default(), None);
        loop {
            let mut datagram = [0; 8];
            if self.world.net().recv(&self.socket, &mut datagram)?.is_some() {
                let [number, price] = [0, 4].map(|at| u32::from_le_bytes([datagram[at], datagram[at + 1], datagram[at + 2], datagram[at + 3]]));
                heard.came += 1;
                if highest.is_none_or(|h| number > h) {
                    (highest, heard.price) = (Some(number), price);
                }
            } else if self.world.clock().now() >= until {
                heard.missed = highest.map_or(0, |h| h + 1 - heard.came);
                return Ok(heard);
            } else {
                self.world.net().poll_by(&self.socket, Interest::READABLE, until)?;
            }
        }
    }
```

The test opens both ends, in one thread:

<!-- file: tests/runner/fixtures/desk/tests/links.rs lines 22-25 -->
```rust
fn ends(w: &SimWorld) -> (Sender<SimWorld>, Receiver<SimWorld>) {
    let [feed, desk] = ["10.0.0.1:7000", "10.0.0.2:7000"].map(|at| at.parse().expect("an address"));
    (Sender::new(w, feed, desk).expect("bound"), Receiver::new(w, desk).expect("bound"))
}
```

## Cut it and join it again

<!-- file: tests/runner/fixtures/desk/tests/links.rs lines 28-44 -->
```rust
fn quotes_sent_while_the_cable_is_cut_are_missed_and_counted() {
    Scenario::from_yaml(CABLE).each_seed(|s| {
        let w = s.world();
        let (mut feed, desk) = ends(&w);
        feed.send(1240).expect("sent");
        expect(&desk.listen_for(A_WHILE).expect("heard").price).eq(1240);

        w.links().cut("feed0", "desk0").expect("both are ends");
        feed.send(1245).expect("sent");
        expect(&desk.listen_for(A_WHILE).expect("heard").came).eq(0);

        w.links().heal("feed0", "desk0").expect("both are ends");
        feed.send(1250).expect("sent");
        expect(&desk.listen_for(A_WHILE).expect("heard").price).eq(1250);
        expect(&w.links().traffic("feed0").expect("an end").sent).eq(3);
    });
}
```

`send` returned `Ok` while the cable was cut, as it does on a real machine: UDP says nothing of a
datagram that is lost. `listen_for(1ms)` took no real time. The clock is the run's own.

`w.links()` is the test's hand on the cables:

| Call | Does |
|---|---|
| `cut(a, b)` | nothing passes between the two, either way. Neither end is told |
| `cut_one_way(from, to)` | `to` still reaches `from` |
| `heal(a, b)` | ends the cuts. What was lost stays lost |
| `set_carrier(end, false)` | pulls the plug: both ends see the link go down |
| `traffic(end)` | how many it sent, how many were lost, how many arrived |

## A bad cable

<!-- file: tests/runner/fixtures/desk/tests/links.rs lines 47-60 -->
```rust
fn a_lossy_cable_never_makes_the_counts_disagree() {
    let lossy = CABLE.replace("latency: [5us, 20us]", "latency: [5us, 20us]\n      datagram: { loss: 10%, reorder: 2 }");
    Scenario::from_yaml(&lossy).each_seed(|s| {
        let w = s.world();
        let (mut feed, desk) = ends(&w);
        for price in 1240..1260 {
            feed.send(price).expect("sent");
        }
        let heard = desk.listen_for(A_WHILE).expect("heard");
        // The last quotes may be lost too, and no later number tells of them.
        expect(&(heard.came + heard.missed)).le(20);
        expect(&heard.price).eq(1240 + heard.came + heard.missed - 1);
    });
}
```

The keys of a link:

| Key | Says |
|---|---|
| `latency:` | the time on the way, one value or `[least, most]` |
| `bandwidth:`, `queue:` | how fast the line is, and how much may wait for it |
| `mtu:` | the largest packet, 1500 bytes if left out |
| `datagram:` | `{ loss: 10%, reorder: 2, duplicate: 1% }`, what happens to datagrams. `reorder: 2`: at most two later ones overtake |
| `loss:` | the part of the packets lost, for protocols that send them again: a card's own, and TCP between machines |
| `lossless: true` | a line that makes the sender wait when the queue is full, rather than drop |
| `corrupt: { slips_past: .. }` | damage that the checksum does not catch |

The test checks what must be true of *every* run: what came and what was missed add up. It does not
say how many are lost, because each seed loses others.

## TCP on one machine

Between the ports of *one* machine, a cable's loss, delay and cuts hold for datagrams and for the cards
of [Devices](13-devices.md). TCP between two addresses of that machine does not go over the link. To
make such a connection fail, put a [fault](09-faults.md) on the call.

TCP between *two* machines does go over it: it waits, sends again what was lost, and is cut
([Several machines](14-several-machines.md)). There one call cuts a whole machine off, stops it for a while
or takes its power ([Faults between machines](15-faults-between-machines.md)).

## Next

[Devices](13-devices.md): cards and GPUs on the same machine.
