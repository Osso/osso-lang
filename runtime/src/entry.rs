//! The runtime functions that compiled code calls through its `Thread`. Code has only their numbers,
//! so it does not depend on the address of the runtime.

use crate::native::{helper, operation};

macro_rules! entries {
    ($($name:ident = $function:expr,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Entry {
            $($name,)*
        }

        impl Entry {
            pub const COUNT: usize = [$(Entry::$name),*].len();

            /// The address of each function, at the position of its number.
            pub fn addresses() -> [usize; Self::COUNT] {
                [$($function as *const () as usize),*]
            }
        }
    };
}

entries! {
    StackOverflow = operation::stack_overflow,
    Free = operation::free,
    Closure = operation::closure,
    Negate = operation::negate,
    Field = operation::field,
    FieldAddress = operation::field_address,
    ItemAddress = operation::item_address,
    Variant = operation::variant,
    TypeOf = operation::type_of,
    IsErr = operation::is_err,
    Record = operation::record,
    Constant = operation::constant,
    CodeOf = operation::code_of,
    FindMethod = operation::find_method,
    Add = operation::add,
    Subtract = operation::subtract,
    Multiply = operation::multiply,
    Divide = operation::divide,
    Remainder = operation::remainder,
    Equal = operation::equal,
    NotEqual = operation::not_equal,
    Less = operation::less,
    LessEqual = operation::less_equal,
    Greater = operation::greater,
    GreaterEqual = operation::greater_equal,
    Interpolate = helper::interpolate(),
    Computed = helper::computed(),
    List = helper::list(),
    Map = helper::map(),
    Range = helper::range(),
    Index = helper::index(),
    Iterate = helper::iterate(),
    Next = helper::next(),
    Shape = helper::shape(),
    Foreign = crate::foreign::call(),
    ContractFailed = helper::contract_failed(),
    AssertFailed = helper::assert_failed(),
}
