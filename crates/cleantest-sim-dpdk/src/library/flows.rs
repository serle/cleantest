//! Flow rules: a match on the Ethernet header, and what becomes of the frames it matches.

use core::{
    ffi::{CStr, c_int},
    ptr,
};

use cleantest_sim::provider::{Provider, fake};
use devlib_dpdk as dpdk;
use devlib_dpdk::abi::{rte_flow, rte_flow_action, rte_flow_action_type, rte_flow_attr, rte_flow_error, rte_flow_error_type, rte_flow_item, rte_flow_item_type};

use super::{EINVAL, ENOTSUP, Refused, card_of, code, rte_errno};
use crate::nic::{Action, Rule};

/// What is wrong with a rule: the code, the part, and a line about it.
type Wrong = (Refused, rte_flow_error_type, &'static CStr);

/// The match an Ethernet item with no mask stands for: both addresses, and not the type.
const USUAL_MASK: [u8; 14] = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 0];

/// Writes what is wrong where the caller asked for it.
///
/// # Safety
///
/// `error` is null, or valid for the write.
unsafe fn tell(error: *mut rte_flow_error, (refused, part, message): Wrong) -> Refused {
    if !error.is_null() {
        let said = rte_flow_error {
            r#type: part,
            cause: ptr::null(),
            message: message.as_ptr(),
        };
        // SAFETY: by the contract.
        unsafe { error.write(said) };
    }
    refused
}

/// Reads the caller's rule.
///
/// # Safety
///
/// Each pointer is null or what `rte_flow_create` is given: an attribute, and lists of items and
/// of actions that each end with their `END`.
unsafe fn rule(attr: *const rte_flow_attr, pattern: *const rte_flow_item, actions: *const rte_flow_action) -> Result<Rule, Wrong> {
    // SAFETY: by the contract.
    let Some(attr) = (unsafe { attr.as_ref() }) else {
        return Err((EINVAL, rte_flow_error_type::ATTR, c"NULL attribute"));
    };
    if attr.bits != rte_flow_attr::INGRESS || attr.group != 0 || attr.priority != 0 {
        return Err((ENOTSUP, rte_flow_error_type::ATTR, c"only ingress rules of group 0 and priority 0 are simulated"));
    }
    // SAFETY: by the contract.
    let (mask, value) = unsafe { header(pattern) }?;
    // SAFETY: by the contract.
    let action = unsafe { fate(actions) }?;
    Ok(Rule { mask, value, action })
}

/// The mask and the value of an Ethernet header that a list of items matches.
///
/// # Safety
///
/// As [`rule`]'s, for `pattern`.
unsafe fn header(mut pattern: *const rte_flow_item) -> Result<([u8; 14], [u8; 14]), Wrong> {
    if pattern.is_null() {
        return Err((EINVAL, rte_flow_error_type::ITEM, c"NULL pattern"));
    }
    let mut matched = ([0; 14], [0; 14]);
    loop {
        // SAFETY: the list goes on to its end, which has not come yet.
        let item = unsafe { pattern.read() };
        match item.r#type {
            rte_flow_item_type::END => return Ok(matched),
            rte_flow_item_type::VOID => {}
            rte_flow_item_type::ETH if item.last.is_null() => {
                if !item.spec.is_null() {
                    // SAFETY: an Ethernet item's value starts with the header's 14 bytes.
                    let value = unsafe { item.spec.cast::<[u8; 14]>().read() };
                    // SAFETY: as its mask does, where it has one.
                    let mask = unsafe { item.mask.cast::<[u8; 14]>().as_ref() };
                    matched = (*mask.unwrap_or(&USUAL_MASK), value);
                }
            }
            _ => return Err((ENOTSUP, rte_flow_error_type::ITEM, c"only an Ethernet header's value and mask are simulated")),
        }
        // SAFETY: not the end, so another follows.
        pattern = unsafe { pattern.add(1) };
    }
}

/// What becomes of a matched frame: exactly one of a list of actions says it.
///
/// # Safety
///
/// As [`rule`]'s, for `actions`.
unsafe fn fate(mut actions: *const rte_flow_action) -> Result<Action, Wrong> {
    let none = (EINVAL, rte_flow_error_type::ACTION, c"one action says what becomes of a frame");
    if actions.is_null() {
        return Err(none);
    }
    let mut said = None;
    loop {
        // SAFETY: the list goes on to its end, which has not come yet.
        let action = unsafe { actions.read() };
        let this = match action.r#type {
            rte_flow_action_type::END => return said.ok_or(none),
            rte_flow_action_type::VOID => None,
            rte_flow_action_type::DROP => Some(Action::Drop),
            rte_flow_action_type::QUEUE if !action.conf.is_null() => {
                // SAFETY: a queue action names its queue by 16 bits.
                Some(Action::Queue(unsafe { action.conf.cast::<u16>().read() }))
            }
            _ => return Err((ENOTSUP, rte_flow_error_type::ACTION, c"only a drop and a queue are simulated")),
        };
        if this.is_some() && said.is_some() {
            return Err(none);
        }
        said = said.or(this);
        // SAFETY: not the end, so another follows.
        actions = unsafe { actions.add(1) };
    }
}

const REFUSED: &CStr = c"the port is not started, or has no such queue";

#[fake(entry = dpdk::rte_flow_validate, on = port_id)]
pub(super) unsafe extern "C" fn rte_flow_validate(
    e: &Provider<'_>,
    port_id: u16,
    attr: *const rte_flow_attr,
    pattern: *const rte_flow_item,
    actions: *const rte_flow_action,
    error: *mut rte_flow_error,
) -> Result<c_int, Refused> {
    let card = card_of(e, port_id)?;
    // SAFETY: the caller's rule.
    let checked = unsafe { rule(attr, pattern, actions) };
    let checked = checked.and_then(|rule| e.card(card, |nic, _| nic.check_rule(&rule)).map_err(|no| (code(no), rte_flow_error_type::UNSPECIFIED, REFUSED)));
    // SAFETY: the caller's place for what is wrong.
    checked.map(|()| 0).map_err(|wrong| unsafe { tell(error, wrong) })
}

#[fake(entry = dpdk::rte_flow_create, on = port_id, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_flow_create(
    e: &Provider<'_>,
    port_id: u16,
    attr: *const rte_flow_attr,
    pattern: *const rte_flow_item,
    actions: *const rte_flow_action,
    error: *mut rte_flow_error,
) -> Result<*mut rte_flow, Refused> {
    let card = card_of(e, port_id)?;
    // SAFETY: the caller's rule.
    let made = unsafe { rule(attr, pattern, actions) };
    let made = made.and_then(|rule| e.card(card, |nic, _| nic.add_rule(rule)).map_err(|no| (code(no), rte_flow_error_type::UNSPECIFIED, REFUSED)));
    // A rule is known by its number, which nothing reads through.
    // SAFETY: the caller's place for what is wrong.
    made.map(ptr::without_provenance_mut).map_err(|wrong| unsafe { tell(error, wrong) })
}

#[fake(entry = dpdk::rte_flow_destroy, on = flow)]
pub(super) unsafe extern "C" fn rte_flow_destroy(e: &Provider<'_>, port_id: u16, flow: *mut rte_flow, error: *mut rte_flow_error) -> Result<c_int, Refused> {
    let card = card_of(e, port_id)?;
    if e.card(card, |nic, _| nic.remove_rule(flow.addr())) {
        return Ok(0);
    }
    e.fail(format!("rte_flow_destroy was given {flow:p}, which is no rule of port {port_id}; a port that stops forgets its rules"));
    // SAFETY: the caller's place for what is wrong.
    Err(unsafe { tell(error, (EINVAL, rte_flow_error_type::HANDLE, c"no such rule")) })
}

#[fake(entry = dpdk::rte_flow_flush, on = port_id)]
pub(super) extern "C" fn rte_flow_flush(e: &Provider<'_>, port_id: u16, _: *mut rte_flow_error) -> Result<c_int, Refused> {
    e.card(card_of(e, port_id)?, |nic, _| nic.remove_rules());
    Ok(0)
}

#[cfg(test)]
mod tests {
    use core::ffi::c_void;

    use super::{Action, ptr, rte_flow_action, rte_flow_action_type, rte_flow_attr, rte_flow_item, rte_flow_item_type, rule};

    #[test]
    fn a_rule_is_read_up_to_its_ends() {
        let attr = rte_flow_attr {
            bits: rte_flow_attr::INGRESS,
            ..Default::default()
        };
        let (value, queue) = ([7_u8; 20], 3_u16);
        let items = [
            rte_flow_item {
                r#type: rte_flow_item_type::ETH,
                spec: value.as_ptr().cast(),
                last: ptr::null(),
                mask: ptr::null(),
            },
            rte_flow_item::default(),
        ];
        let actions = [
            rte_flow_action {
                r#type: rte_flow_action_type::QUEUE,
                conf: (&raw const queue).cast::<c_void>(),
            },
            rte_flow_action::default(),
        ];
        // SAFETY: both lists end with their `END`, which is 0.
        let read = unsafe { rule(&raw const attr, items.as_ptr(), actions.as_ptr()) }.expect("simulated");
        assert_eq!((read.action, read.value, read.mask[0], read.mask[13]), (Action::Queue(3), [7; 14], 0xff, 0));
        // SAFETY: as above.
        let none = unsafe { rule(&raw const attr, items.as_ptr(), actions[1..].as_ptr()) };
        assert_eq!(none.map_err(|(code, ..)| code.get()).err(), Some(libc::EINVAL));
    }
}
