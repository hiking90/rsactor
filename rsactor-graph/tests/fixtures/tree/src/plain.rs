mod inline {
    #[path = "other.rs"]
    mod inner;
}

#[path = "elsewhere"]
mod moved {
    mod leaf;
}
