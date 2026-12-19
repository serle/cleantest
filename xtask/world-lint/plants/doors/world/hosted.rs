//! The planted world: `os` is its own type's, `random` is the host's part over its kernel, and
//! `net` is the contract's stand-in.

impl World for SimWorld {
    type Os = SimOs;
    type Random = LibcRandom<SimKernel>;
    type Net = NoNet;
}
