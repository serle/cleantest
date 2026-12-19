//! The planted `SimWorld` side: `gamma` is missing, `eta` is left to the contract, `lambda` and
//! `omicron` are written as refusals, and `iota`, `kappa`, `mu`, `chi` and `psi` forward to the
//! host part, `nu` through a helper and `xi` through a binding; `pi` destructures `self`, `rho`
//! forwards through a free function and `sigma` through a helper trait's default method, `tau`
//! through a local bound to `self` and `phi` through `(*self)`, each calling the accessor that
//! returns `inner`, none with a `RAW_CALLS` row; `upsilon` is its own answer, calling a method
//! named like a forwarder on another value.

impl crate::Os for SimOs {
    fn at(&self) {}
    fn alpha(&self) {}
    fn beta(&self) {}
    fn delta(&self) {}
    fn epsilon(&self) {}
    fn iota(&self) {
        self.inner.iota()
    }
    fn kappa(&self) {
        self.inner.kappa()
    }
    fn mu(&self) {
        self.inner.mu()
    }
    fn nu(&self) {
        self.on_host()
    }
    fn xi(&self) {
        let host = &self.inner;
        host.xi()
    }
    fn pi(&self) {
        let Self { inner, .. } = self;
        inner.pi()
    }
    fn rho(&self) {
        host_rho(self)
    }
    fn sigma(&self) {
        self.on_host_sigma()
    }
    fn tau(&self) {
        let me = self;
        me.host().tau()
    }
    fn phi(&self) {
        (*self).host().phi()
    }
    fn upsilon(&self) {
        let model = Model;
        model.mu()
    }
    fn chi(&self) {
        self.inner.chi()
    }
    fn psi(&self) {
        self.inner.psi()
    }
    fn lambda(&self) -> io::Result<()> {
        unsupported()
    }
    fn omicron(&self) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn omega(&self) {}
    fn digamma(&self) {}
    fn koppa(&self) {}
    fn sampi(&self) {}
    fn heta(&self) {}
    fn san(&self) {}
    fn __hidden(&self) {}
}

fn host_rho(os: &SimOs) {
    os.inner.rho()
}

trait OnHost {
    fn on_host_sigma(&self) {
        self.host().sigma()
    }
    fn host(&self) -> &Inner;
}

impl OnHost for SimOs {
    fn host(&self) -> &Inner {
        &self.inner
    }
}

impl SimOs {
    fn on_host(&self) {
        let host = &self.inner;
        host.nu()
    }
}
