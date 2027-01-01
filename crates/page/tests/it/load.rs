#![forbid(unsafe_code)]

#[test]
fn title_from_head_and_script() {
    let mut p = untra_page::Page::load(
        b"<!DOCTYPE html><title> a  b </title><body><script>document.title += '!'</script>",
    );
    assert_eq!(p.title(), "a b!");
    assert_eq!(
        p.evaluate("document.body instanceof HTMLElement").unwrap(),
        "true"
    );
    assert!(
        p.evaluate("new Node()")
            .unwrap_err()
            .contains("Illegal constructor")
    );
}
