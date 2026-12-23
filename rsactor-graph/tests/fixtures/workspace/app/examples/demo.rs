use mock::MockRouter;

fn main() {
    let _ = rsactor::spawn::<MockRouter>(MockRouter);
}
