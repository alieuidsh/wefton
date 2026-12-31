//! Register Linux isolation cases by name on Windows. Print the reason even
//! when explicitly running ignored tests, without launching an uncontained child.
macro_rules! skip {
    ($name:ident) => {
        #[test]
        #[ignore = "requires Linux Bubblewrap containment, unavailable on Windows"]
        fn $name() {
            eprintln!(
                "SKIP {} requires Linux Bubblewrap, unavailable on Windows",
                stringify!($name)
            );
        }
    };
}

pub(crate) use skip;
