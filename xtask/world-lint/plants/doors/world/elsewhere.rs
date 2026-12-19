//! The same world with `random` a type that is neither its own, the host's over its kernel, nor
//! a stand-in.

impl World for SimWorld {
    type Os = SimOs;
    type Random = Dice;
    type Net = NoNet;
}
