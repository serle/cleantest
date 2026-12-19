//! Requests no `devlib-wayland` sends: each is refused by the number its protocol gives it.

mod client;

use cleantest_contract::SimWorld;
use cleantest_sim_wayland::{Scene, SimCompositor};
use devlib_wayland::{
    Fourcc,
    wire::{
        self, Fixed, Kind, NewId, ObjectId, wl_compositor, wl_seat, wl_surface, wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1, wp_fractional_scale_manager_v1, wp_linux_drm_syncobj_manager_v1,
        wp_linux_drm_syncobj_surface_v1, wp_viewport, xdg_surface, xdg_toplevel, xdg_wm_base, zxdg_toplevel_decoration_v1,
    },
};

use self::client::Raw;
use super::runs;

/// The interface and the number of an error, and a client that earns it.
type Case = (&'static str, u32, fn(&SimWorld) -> Raw);

/// Runs each of `cases` on a connection of its own.
#[track_caller]
fn refused(name: &str, cases: &'static [Case]) {
    runs(name, |w, _| {
        for (at, (interface, code, client)) in cases.iter().enumerate() {
            let desktop = SimCompositor::start(&w, Scene::default());
            let mut raw = client(&w);
            raw.settle();
            let case = format!("case {at}: {interface}, code {code}");
            assert!(raw.over, "{case}: the connection goes on");
            assert_eq!(raw.error, Some(*code), "{case}");
            drop(raw);
            let seen = desktop.stop();
            let told: Vec<_> = seen.refused.iter().map(|r| (r.interface, r.code)).collect();
            assert_eq!(told, [(*interface, *code)], "{case}: {:?}", seen.refused);
        }
    });
}

/// A client with a window, after `requests`.
fn after(w: &SimWorld, requests: impl FnOnce(&mut Raw)) -> Raw {
    let mut raw = Raw::with_window(w);
    requests(&mut raw);
    raw
}

/// A client with a surface that has no role, after `requests`.
fn bare(w: &SimWorld, requests: impl FnOnce(&mut Raw)) -> Raw {
    let mut raw = Raw::connect(w);
    requests(&mut raw);
    raw
}

fn role_of(raw: &mut Raw, surface: ObjectId) {
    let id = raw.new_id();
    raw.send(raw.base, &xdg_wm_base::Request::get_xdg_surface { id, surface });
}

#[test]
fn the_connections_own_errors() {
    const CASES: &[Case] = &[
        // A request of an object nobody made.
        ("wl_display", 0, |w| bare(w, |raw| raw.send(ObjectId::new(77).expect("a number"), &wl_surface::Request::commit {}))),
        // A request no interface has, a message shorter than its header, and one too long.
        ("wl_display", 1, |w| Raw::connect(w).header(8 << 16 | 99)),
        ("wl_display", 1, |w| Raw::connect(w).header(4 << 16)),
        ("wl_display", 1, |w| Raw::connect(w).header(8192 << 16)),
        // A plane without its descriptor.
        ("wl_display", 1, |w| {
            bare(w, |raw| {
                raw.planes();
                raw.send(raw.params, &Raw::add(0, 0, 0));
            })
        }),
        // A number in use, and one that leaves a gap.
        ("wl_display", 0, |w| {
            bare(w, |raw| raw.send(raw.compositor, &wl_compositor::Request::create_surface { id: NewId(raw.surface) }))
        }),
        ("wl_display", 0, |w| {
            bare(w, |raw| {
                raw.last += 5;
                raw.new_surface();
            })
        }),
        // An object of another kind, and one that is not there.
        ("wl_display", 0, |w| bare(w, |raw| role_of(raw, raw.compositor))),
        ("wl_display", 0, |w| bare(w, |raw| role_of(raw, ObjectId::new(99).expect("a number")))),
        // A global at a version it is not offered at.
        ("wl_display", 0, |w| {
            bare(w, |raw| {
                raw.bind_as(Kind::wl_seat, |offered| offered + 1);
            })
        }),
    ];
    refused("wayland-raw-display", CASES);
}

#[test]
fn the_windows_errors() {
    const CASES: &[Case] = &[
        // A buffer attached beside its place; a surface destroyed before its role.
        ("wl_surface", 3, |w| {
            after(w, |raw| raw.send(raw.surface, &wl_surface::Request::attach { buffer: raw.buffer, x: 1, y: 0 }))
        }),
        ("wl_surface", 4, |w| after(w, |raw| raw.send(raw.surface, &wl_surface::Request::destroy {}))),
        ("xdg_wm_base", 0, |w| after(w, |raw| role_of(raw, raw.surface))),
        ("xdg_wm_base", 1, |w| after(w, |raw| raw.send(raw.base, &xdg_wm_base::Request::destroy {}))),
        // A role after a picture.
        ("xdg_wm_base", 4, |w| {
            bare(w, |raw| {
                raw.picture();
                raw.attach();
                raw.role();
            })
        }),
        // Maximised, with a picture of its own size.
        ("xdg_wm_base", 4, |w| {
            after(w, |raw| {
                raw.explicit();
                raw.send(raw.toplevel, &xdg_toplevel::Request::set_maximized {});
                raw.settle();
                let serial = raw.configured.expect("a size");
                raw.send(raw.xdg, &xdg_surface::Request::ack_configure { serial });
                raw.attach();
                raw.points(1, 2);
                raw.commit();
            })
        }),
        ("xdg_surface", 1, |w| {
            bare(w, |raw| {
                role_of(raw, raw.surface);
                raw.commit();
            })
        }),
        ("xdg_surface", 2, |w| {
            after(w, |raw| {
                let id = raw.new_id();
                raw.send(raw.xdg, &xdg_surface::Request::get_toplevel { id });
            })
        }),
        // A picture before the first size was answered.
        ("xdg_surface", 3, |w| {
            bare(w, |raw| {
                raw.role();
                raw.picture();
                raw.attach();
            })
        }),
        // A size answered twice, and one never said.
        ("xdg_surface", 4, |w| {
            after(w, |raw| {
                let serial = raw.configured.expect("a size");
                raw.send(raw.xdg, &xdg_surface::Request::ack_configure { serial });
            })
        }),
        ("xdg_surface", 4, |w| after(w, |raw| raw.send(raw.xdg, &xdg_surface::Request::ack_configure { serial: 9999 }))),
        ("xdg_surface", 6, |w| after(w, |raw| raw.send(raw.xdg, &xdg_surface::Request::destroy {}))),
        ("xdg_toplevel", 0, |w| {
            after(w, |raw| {
                let seat = raw.bind(Kind::wl_seat);
                raw.send(raw.toplevel, &xdg_toplevel::Request::resize { seat, serial: 1, edges: 3 });
            })
        }),
        ("xdg_toplevel", 2, |w| {
            after(w, |raw| {
                raw.send(raw.toplevel, &xdg_toplevel::Request::set_min_size { width: 300, height: 300 });
                raw.send(raw.toplevel, &xdg_toplevel::Request::set_max_size { width: 200, height: 400 });
                raw.commit();
            })
        }),
        ("zxdg_toplevel_decoration_v1", 0, |w| {
            after(w, |raw| {
                raw.attach();
                raw.decoration();
            })
        }),
        ("zxdg_toplevel_decoration_v1", 1, |w| {
            after(w, |raw| {
                raw.decoration();
                raw.decoration();
            })
        }),
        ("zxdg_toplevel_decoration_v1", 2, |w| {
            after(w, |raw| {
                raw.decoration();
                raw.send(raw.toplevel, &xdg_toplevel::Request::destroy {});
            })
        }),
        ("zxdg_toplevel_decoration_v1", 3, |w| {
            after(w, |raw| {
                let bar = raw.decoration();
                raw.send(bar, &zxdg_toplevel_decoration_v1::Request::set_mode { mode: 7 });
            })
        }),
    ];
    refused("wayland-raw-window", CASES);
}

/// A client with an image of these planes `(place, offset, modifier)`, and a size.
fn image(w: &SimWorld, planes: &[(u32, u32, u32)], size: [i32; 2]) -> Raw {
    bare(w, |raw| {
        raw.planes();
        for (at, offset, modifier) in planes {
            raw.plane(*at, *offset, *modifier);
        }
        raw.create(size, Fourcc::XRGB8888);
    })
}

#[test]
fn the_images_errors() {
    const PARAMS: &str = "zwp_linux_buffer_params_v1";
    const CASES: &[Case] = &[
        (PARAMS, 0, |w| {
            let raw = image(w, &[(0, 0, 0)], [32, 32]);
            raw.create([32, 32], Fourcc::XRGB8888);
            raw
        }),
        (PARAMS, 0, |w| {
            let raw = image(w, &[(0, 0, 0)], [32, 32]);
            raw.plane(0, 0, 0);
            raw
        }),
        (PARAMS, 1, |w| image(w, &[(4, 0, 0)], [32, 32])),
        (PARAMS, 2, |w| image(w, &[(0, 0, 0), (0, 0, 0)], [32, 32])),
        // No plane at all; a second without a first; a third without a second.
        (PARAMS, 3, |w| image(w, &[], [32, 32])),
        (PARAMS, 3, |w| image(w, &[(1, 0, 0)], [32, 32])),
        (PARAMS, 3, |w| image(w, &[(0, 0, 0), (2, 0, 0)], [32, 32])),
        (PARAMS, 4, |w| image(w, &[(0, 0, 0), (1, 0, 1)], [32, 32])),
        (PARAMS, 5, |w| image(w, &[(0, 0, 0)], [0, 32])),
        // Past the end of the memory: by the rows, and by the offset.
        (PARAMS, 6, |w| image(w, &[(0, 0, 0)], [32, 4096])),
        (PARAMS, 6, |w| image(w, &[(0, 64 * 4096, 0)], [32, 32])),
    ];
    refused("wayland-raw-image", CASES);
}

#[test]
fn the_explicit_syncs_errors() {
    use wp_linux_drm_syncobj_manager_v1::Request as Manager;
    const MANAGER: &str = "wp_linux_drm_syncobj_manager_v1";
    const SURFACE: &str = "wp_linux_drm_syncobj_surface_v1";
    const CASES: &[Case] = &[
        (MANAGER, 0, |w| {
            after(w, |raw| {
                let (manager, id) = (raw.explicit(), raw.new_id());
                raw.send(manager, &Manager::get_surface { id, surface: raw.surface });
            })
        }),
        // A descriptor that is a dma-buf.
        (MANAGER, 1, |w| {
            after(w, |raw| {
                let (manager, id) = (raw.explicit(), raw.new_id());
                raw.send_memory(manager, &Manager::import_timeline { id, fd: wire::Fd });
            })
        }),
        // Its surface is gone.
        (SURFACE, 1, |w| {
            bare(w, |raw| {
                raw.explicit();
                raw.send(raw.surface, &wl_surface::Request::destroy {});
                raw.points(1, 2);
            })
        }),
        (SURFACE, 3, |w| {
            after(w, |raw| {
                raw.explicit();
                raw.points(1, 2);
                raw.commit();
            })
        }),
        (SURFACE, 4, |w| {
            after(w, |raw| {
                raw.explicit();
                raw.attach();
                raw.commit();
            })
        }),
        (SURFACE, 5, |w| {
            after(w, |raw| {
                raw.explicit();
                raw.attach();
                let (timeline, point_hi, point_lo) = (raw.timeline, 0, 1);
                raw.send(raw.sync, &wp_linux_drm_syncobj_surface_v1::Request::set_acquire_point { timeline, point_hi, point_lo });
                raw.commit();
            })
        }),
        (SURFACE, 6, |w| {
            after(w, |raw| {
                raw.explicit();
                raw.attach();
                raw.points(2, 2);
                raw.commit();
            })
        }),
    ];
    refused("wayland-raw-sync", CASES);
}

/// A client whose picture is shown by a square part of `side` from `x` on, in eighths of a pixel.
fn part(w: &SimWorld, x: i32, side: i32) -> Raw {
    after(w, |raw| {
        raw.explicit();
        let viewport = raw.viewport();
        let eighths = |n: i32| Fixed(n * 32);
        let source = wp_viewport::Request::set_source {
            x: eighths(x),
            y: eighths(0),
            width: eighths(side),
            height: eighths(side),
        };
        raw.send(viewport, &source);
        raw.attach();
        raw.points(1, 2);
        raw.commit();
    })
}

#[test]
fn the_other_protocols_errors() {
    const CASES: &[Case] = &[
        ("wp_viewporter", 0, |w| {
            after(w, |raw| {
                raw.viewport();
                raw.viewport();
            })
        }),
        ("wp_viewport", 0, |w| {
            after(w, |raw| {
                let viewport = raw.viewport();
                raw.send(viewport, &wp_viewport::Request::set_destination { width: 0, height: 5 });
            })
        }),
        // A part of 4.5 pixels with no size to show it at, and one that ends past the picture.
        ("wp_viewport", 1, |w| part(w, 0, 36)),
        ("wp_viewport", 2, |w| part(w, 8, 256)),
        ("wp_viewport", 3, |w| {
            bare(w, |raw| {
                let viewport = raw.viewport();
                raw.send(raw.surface, &wl_surface::Request::destroy {});
                raw.send(viewport, &wp_viewport::Request::set_destination { width: 5, height: 5 });
            })
        }),
        ("wp_fractional_scale_manager_v1", 0, |w| {
            after(w, |raw| {
                let manager = raw.bind(Kind::wp_fractional_scale_manager_v1);
                for _ in 0..2 {
                    let id = raw.new_id();
                    raw.send(manager, &wp_fractional_scale_manager_v1::Request::get_fractional_scale { id, surface: raw.surface });
                }
            })
        }),
        ("wp_cursor_shape_device_v1", 1, |w| {
            bare(w, |raw| {
                let (seat, shapes) = (raw.bind(Kind::wl_seat), raw.bind(Kind::wp_cursor_shape_manager_v1));
                let (id, cursor_shape_device) = (raw.new_id(), raw.new_id());
                raw.send(seat, &wl_seat::Request::get_pointer { id });
                raw.send(shapes, &wp_cursor_shape_manager_v1::Request::get_pointer { cursor_shape_device, pointer: id.0 });
                raw.send(cursor_shape_device.0, &wp_cursor_shape_device_v1::Request::set_shape { serial: 1, shape: 99 });
            })
        }),
    ];
    refused("wayland-raw-others", CASES);
}
