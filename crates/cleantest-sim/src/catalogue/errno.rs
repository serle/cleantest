//! The errnos a catalogue row may name (every Linux errno, `asm-generic/errno*.h`), each its
//! value: a row naming any other is a compile error at the name.
//!
//! Aliases share a value (`EWOULDBLOCK` is `EAGAIN`, `EOPNOTSUPP` is `ENOTSUP`); the first spelling
//! of a value is the one a message uses when no row names it.

/// Each errno as a constant, and the table of names and values.
macro_rules! errnos {
    ($($name:ident)*; $($unlisted:ident = $value:literal)*) => {
        $(
            #[doc = concat!("`", stringify!($name), "`.")]
            pub const $name: i32 = libc::$name;
        )*
        $(
            #[doc = concat!("`", stringify!($unlisted), "`, which the kernel keeps to itself and `libc` leaves out.")]
            pub const $unlisted: i32 = $value;
        )*
        /// Every errno a row may name, with its value, in this order.
        pub const ERRNOS: &[(&str, i32)] = &[$((stringify!($name), $name),)* $((stringify!($unlisted), $unlisted),)*];
    };
}

errnos! {
    E2BIG EACCES EAGAIN EBUSY EDQUOT EEXIST EFBIG EINTR EINVAL EIO EISDIR ELOOP EMFILE EMLINK
    ENAMETOOLONG ENFILE ENODATA ENODEV ENOENT ENOLCK ENOMEM ENOSPC ENOSYS ENOTDIR ENOTEMPTY ENOTSUP
    ENXIO EOPNOTSUPP EOVERFLOW EPERM ERANGE EROFS ESTALE ETXTBSY EWOULDBLOCK EXDEV EBADF EFAULT
    EADDRINUSE EADDRNOTAVAIL EADV EAFNOSUPPORT EALREADY EBADE EBADFD EBADMSG EBADR EBADRQC EBADSLT
    EBFONT ECANCELED ECHILD ECHRNG ECOMM ECONNABORTED ECONNREFUSED ECONNRESET EDEADLK EDEADLOCK
    EDESTADDRREQ EDOM EDOTDOT EHOSTDOWN EHOSTUNREACH EHWPOISON EIDRM EILSEQ EINPROGRESS EISCONN
    EISNAM EKEYEXPIRED EKEYREJECTED EKEYREVOKED EL2HLT EL2NSYNC EL3HLT EL3RST ELIBACC ELIBBAD
    ELIBEXEC ELIBMAX ELIBSCN ELNRNG EMEDIUMTYPE EMSGSIZE EMULTIHOP ENAVAIL ENETDOWN ENETRESET
    ENETUNREACH ENOANO ENOBUFS ENOCSI ENOEXEC ENOKEY ENOLINK ENOMEDIUM ENOMSG ENONET ENOPKG
    ENOPROTOOPT ENOSR ENOSTR ENOTBLK ENOTCONN ENOTNAM ENOTRECOVERABLE ENOTSOCK ENOTTY ENOTUNIQ
    EOWNERDEAD EPFNOSUPPORT EPIPE EPROTO EPROTONOSUPPORT EPROTOTYPE EREMCHG EREMOTE EREMOTEIO
    ERESTART ERFKILL ESHUTDOWN ESOCKTNOSUPPORT ESPIPE ESRCH ESRMNT ESTRPIPE ETIME ETIMEDOUT
    ETOOMANYREFS EUCLEAN EUNATCH EUSERS EXFULL;
    ERESTARTNOINTR = 513
}
