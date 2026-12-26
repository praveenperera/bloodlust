//! A duty is fulfilled once, belongs to one value and cannot be made up by another module

use bloodlust::linear::Duty;

mod upload {
    use bloodlust::linear::Duty;

    pub struct Upload {
        pub name: String,
        duty: Duty,
    }

    impl Upload {
        pub fn new() -> Self {
            Self {
                name: String::new(),
                duty: Duty::new(),
            }
        }

        pub fn finish(self) -> String {
            self.duty.fulfil();
            self.name
        }
    }
}

fn main() {}

fn second_fulfil(duty: Duty) {
    duty.fulfil();
    #[cfg(feature = "broken")]
    duty.fulfil(); //~ use of moved value: `duty`
}

fn copied(duty: Duty) {
    #[cfg(feature = "broken")]
    duty.clone().fulfil(); //~ no method named `clone` found for struct `Duty`
    duty.fulfil();
}

fn finished_from_outside(upload: upload::Upload) {
    #[cfg(not(feature = "broken"))]
    upload.finish();
    #[cfg(feature = "broken")]
    upload.duty.fulfil(); //~ field `duty` of struct `Upload` is private
}

fn opened() -> upload::Upload {
    upload::Upload::new()
}
