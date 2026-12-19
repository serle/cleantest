//! The regressions lane's own checks: the signature escape and the saved file's shape and name.

use super::{SavedFileError, check_saved, escape};

#[test]
fn a_signature_escapes_as_the_spec_writes_it() {
    assert_eq!(escape("Mismatch: expect.popped[] @pop"), "mismatch.expect.popped.pop");
    assert_eq!(escape("Refused: push/Full @push"), "refused.push.full.push");
    assert_eq!(escape("End: leak region @read"), "end.leak_region.read");
}

#[test]
fn a_saved_file_is_checked_for_its_shape_and_name() {
    let text = "type: Ring\nmeta: { found_by: generate, signature: 'Mismatch: steps[].out @pop' }\nsteps: [ pop ]\n";
    check_saved("generated.mismatch.steps.out.pop.yaml", text).expect("the name is the signature's");
    check_saved("generated.mismatch.steps.out.pop_2.yaml", text).expect("a numbered name is the signature's too");
    let misnamed = check_saved("generated.wrong.yaml", text).expect_err("the name is not the signature's");
    assert!(matches!(misnamed, SavedFileError::Misnamed { .. }), "{misnamed}");
    assert!(misnamed.to_string().contains("its name is not the one its signature gives"));
    assert!(matches!(check_saved("bare.yaml", "steps: [ pop ]\n"), Err(SavedFileError::NoType)));
}
