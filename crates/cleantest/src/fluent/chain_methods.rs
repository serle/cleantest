//! The matcher methods every chain shares, written once.

// The matcher methods of every chain (`expect`, `s.expect`, `expect_eventually`,
// `expect_consistently`): one list, so the polled chains take every core matcher.
macro_rules! chain_methods {
    () => {
        /// Checks that the value matches the YAML literal `yaml`, which may hold operators. A map or
        /// list that ends with `..` matches partially (the keys or items it names); without `..`, exactly.
        ///
        /// # Panics
        ///
        /// When the YAML does not parse.
        #[track_caller]
        pub fn is(self, yaml: &str) -> Self {
            let op = Expectation::yaml(yaml);
            self.check(&op)
        }
        /// Checks that the value is equal to `v` (YAML `$eq`).
        pub fn eq(self, v: impl Operand) -> Self {
            self.check_typed("$eq", &v)
        }
        /// Checks that the value is not equal to `v` (YAML `$ne`).
        pub fn ne(self, v: impl Operand) -> Self {
            self.check_typed("$ne", &v)
        }
        /// Checks that the value is less than `v` (YAML `$lt`).
        pub fn lt(self, v: impl Operand) -> Self {
            self.check_typed("$lt", &v)
        }
        /// Checks that the value is at most `v` (YAML `$le`).
        pub fn le(self, v: impl Operand) -> Self {
            self.check_typed("$le", &v)
        }
        /// Checks that the value is greater than `v` (YAML `$gt`).
        pub fn gt(self, v: impl Operand) -> Self {
            self.check_typed("$gt", &v)
        }
        /// Checks that the value is at least `v` (YAML `$ge`).
        pub fn ge(self, v: impl Operand) -> Self {
            self.check_typed("$ge", &v)
        }
        /// Checks that the value is within `max_abs_error` of `v`, as googletest's `near` (YAML `$near: [v, max_abs_error]`).
        pub fn near(self, v: impl Operand, max_abs_error: f64) -> Self {
            self.check(&m::near(v, max_abs_error))
        }
        /// Checks that the value is equal to one of `items` (YAML `$one_of`).
        pub fn one_of<I: $crate::Report>(self, items: impl IntoIterator<Item = I>) -> Self {
            self.check(&m::one_of(items))
        }
        /// Checks that the value is equal to none of `items` (YAML `$none_of`).
        pub fn none_of<I: $crate::Report>(self, items: impl IntoIterator<Item = I>) -> Self {
            self.check(&m::none_of(items))
        }
        /// Checks that the value is a string the regex `re` matches whole (anchored, as googletest's) (YAML `$matches_regex`).
        pub fn matches_regex(self, re: &str) -> Self {
            self.check(&m::matches_regex(re))
        }
        /// Checks that the value is a string containing `s` (YAML `$contains_substring`).
        pub fn contains_substring(self, s: &str) -> Self {
            self.check(&m::contains_substring(s))
        }
        /// Checks that the value is a string starting with `p` (YAML `$starts_with`).
        pub fn starts_with(self, p: &str) -> Self {
            self.check(&m::starts_with(p))
        }
        /// Checks that the value is a string ending with `p` (YAML `$ends_with`).
        pub fn ends_with(self, p: &str) -> Self {
            self.check(&m::ends_with(p))
        }
        /// Checks that the value has an item (or a map value) that `m` matches (YAML `$contains`).
        pub fn contains(self, m: impl $crate::IntoExpectation) -> Self {
            self.check(&m::contains(m))
        }
        /// Checks that the value has every one of `items` among its items (YAML `$superset_of`).
        pub fn superset_of<I: $crate::Report>(self, items: impl IntoIterator<Item = I>) -> Self {
            self.check(&m::superset_of(items))
        }
        /// Checks that the value has only items that are among `items` (YAML `$subset_of`).
        pub fn subset_of<I: $crate::Report>(self, items: impl IntoIterator<Item = I>) -> Self {
            self.check(&m::subset_of(items))
        }
        /// Checks that the value has the items of `items`, in any order (YAML `$unordered_elements_are`).
        pub fn unordered_elements_are<I: $crate::Report>(self, items: impl IntoIterator<Item = I>) -> Self {
            self.check(&m::unordered_elements_are(items))
        }
        /// Checks that the value has a length `n` matches: a list's or a map's items, a string's bytes (as `str::len`), or bytes (YAML `$len`).
        pub fn len(self, n: impl $crate::IntoExpectation) -> Self {
            self.check(&m::len(n))
        }
        /// Checks that the value is a string whose count of characters `n` matches, as googletest's `char_count` (YAML `$char_count`).
        pub fn char_count(self, n: impl $crate::IntoExpectation) -> Self {
            self.check(&m::char_count(n))
        }
        /// Checks that the value is empty, as googletest's `is_empty` (YAML `$is_empty`).
        pub fn is_empty(self) -> Self {
            self.check(&m::is_empty())
        }
        /// Checks that the value is sorted ascending, as std's `is_sorted` (YAML `$is_sorted`).
        pub fn is_sorted(self) -> Self {
            self.check(&m::is_sorted())
        }
        /// Checks that the value has no item twice (YAML `$all_unique`).
        pub fn all_unique(self) -> Self {
            self.check(&m::all_unique())
        }
        /// Checks that the value is bytes equal to the hex `h` (YAML `$hex`).
        pub fn hex(self, h: &str) -> Self {
            self.check(&m::hex(h))
        }
        /// Checks that the value has the type `t`: null, bool, int, float, number, string, bytes, duration, slot, list or map (YAML `$type`).
        pub fn has_type(self, t: &str) -> Self {
            self.check(&m::has_type(t))
        }
        /// Checks that the value is the enum variant whose reported name is `name` (YAML `$variant`).
        pub fn variant(self, name: &str) -> Self {
            self.check(&m::variant(name))
        }
        /// Checks that the value is `Some`, and `m` matches the inside (`m::anything()` for any value) (YAML `$some`).
        pub fn some(self, m: impl $crate::IntoExpectation) -> Self {
            self.check(&m::some(m))
        }
        /// Checks that the value is `None`, reported as null (YAML `null`).
        pub fn none(self) -> Self {
            self.check(&m::none())
        }
        /// Checks that the value is `Some` of any value (YAML `$some: { $anything: true }`).
        pub fn is_some(self) -> Self {
            self.check(&m::is_some())
        }
        /// Checks that the value is `Ok` of any value (YAML `{ Ok: { $anything: true } }`).
        pub fn is_ok(self) -> Self {
            self.check(&m::is_ok())
        }
        /// Checks that the value is `Err` of any value (YAML `{ Err: { $anything: true } }`).
        pub fn is_err(self) -> Self {
            self.check(&m::is_err())
        }
        /// Checks that the value is `Ok`, and `m` matches the inside (YAML `{ Ok: m }`).
        pub fn ok(self, m: impl $crate::IntoExpectation) -> Self {
            self.check(&m::ok(m))
        }
        /// Checks that the value is `Err`, and `m` matches the inside (YAML `{ Err: m }`).
        pub fn err(self, m: impl $crate::IntoExpectation) -> Self {
            self.check(&m::err(m))
        }
        /// Checks that the value is NaN, as googletest's `is_nan` (YAML `$is_nan`).
        pub fn is_nan(self) -> Self {
            self.check(&m::is_nan())
        }
        /// Checks that the value is finite, as googletest's `is_finite` (YAML `$is_finite`).
        pub fn is_finite(self) -> Self {
            self.check(&m::is_finite())
        }
        /// Checks that the value may be anything: not checked, on purpose, as googletest's `anything` (YAML `$anything`).
        pub fn anything(self) -> Self {
            self.check(&m::anything())
        }
        /// Checks that the value is a map without the key `key` (YAML `{ key: { $absent: true }, .. }`).
        ///
        /// # Panics
        ///
        /// When `key` does not make a YAML key.
        pub fn absent(self, key: &str) -> Self {
            self.check(&m::absent(key))
        }
        /// Checks that the value is not matched by `m` (YAML `$not`).
        pub fn not(self, m: impl $crate::IntoExpectation) -> Self {
            self.check(&m::not(m))
        }
        /// Checks that the value is matched by at least one of `ms` (YAML `$any_of`).
        pub fn any_of<const N: usize>(self, ms: [Expectation; N]) -> Self {
            self.check(&m::any_of(ms))
        }
        /// Checks that the value is matched by every one of `ms` (YAML `$all_of`).
        pub fn all_of<const N: usize>(self, ms: [Expectation; N]) -> Self {
            self.check(&m::all_of(ms))
        }
        /// Checks that the value has every item (or map value) matched by `m`; each failing one is its own line (YAML `$each`).
        pub fn each(self, m: impl $crate::IntoExpectation) -> Self {
            self.check(&m::each(m))
        }
        /// Checks that the value satisfies the custom matcher `m`, the same definition YAML names (YAML `$satisfies: name`).
        pub fn satisfies(self, m: impl $crate::Matcher + 'static) -> Self {
            self.check(&m::satisfies(m))
        }
        /// Checks that the value satisfies the custom matcher `m` given `arg` (YAML `$satisfies: { name: arg }`).
        pub fn satisfies_with(self, m: impl $crate::Matcher + 'static, arg: impl $crate::Report) -> Self {
            self.check(&m::satisfies_with(m, arg))
        }
    };
}
pub(crate) use chain_methods;
