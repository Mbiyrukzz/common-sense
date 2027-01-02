//! The functions that are built into the VM, and what they take and give.

use std::fmt;

use crate::format::{DecodeError, Reader};
use crate::instr::Operand;

/// A type in the signature of a native function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Bool,
    Str,
    Bytes,
    /// Any List with elements that are one Int each.
    Ints,
    /// Any List with elements that are one String each.
    Strs,
    /// The same with two Strings each.
    Pairs,
    /// A List whose elements have the parts of a Json: three Ints, with a Bool
    /// after the first, a String, a List like itself, and a `JsonMap`.
    JsonList,
    /// A Map from String to the same parts.
    JsonMap,
    /// A database.
    Link,
    /// A List of values for a database: two Ints, a Float, a String and Bytes each. The first Int says
    /// where the value is, see `std/sql.cns`.
    Cells,
}

impl Kind {
    pub fn is_object(self) -> bool {
        !matches!(self, Kind::Int | Kind::Float | Kind::Bool)
    }
}

/// Defines the native functions once: their numbers in bytecode, their names
/// and their signatures all come from this table.
macro_rules! natives {
    ($( $(#[$doc:meta])* $code:literal
        $name:ident ($($param:ident),*) -> ($($result:ident),*) )*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Native {
            $( $(#[$doc])* $name, )*
        }

        impl Native {
            pub const ALL: &[Native] = &[$( Native::$name ),*];

            /// The types of the arguments: first the words, then the objects.
            pub fn params(self) -> &'static [Kind] {
                match self {
                    $( Native::$name => &[$( Kind::$param ),*], )*
                }
            }

            /// The types of the results, in the same order.
            pub fn results(self) -> &'static [Kind] {
                match self {
                    $( Native::$name => &[$( Kind::$result ),*], )*
                }
            }
        }

        impl Operand for Native {
            fn write(self, out: &mut Vec<u8>) {
                out.push(match self {
                    $( Native::$name => $code, )*
                });
            }
            fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                match r.u8()? {
                    $( $code => Ok(Native::$name), )*
                    _ => Err(r.error("unknown native function")),
                }
            }
        }
    };
}

// Positions and lengths count characters. A result that may be missing is an
// Option: 0 and the value, or 1 and a zero. A Decimal is two Ints, see `Decimal`.
natives! {
    0x01 Length(Str) -> (Int)
    /// Whether the first String has the second one in it.
    0x02 Contains(Str, Str) -> (Bool)
    0x03 StartsWith(Str, Str) -> (Bool)
    0x04 EndsWith(Str, Str) -> (Bool)
    /// Where the second String first appears in the first one, if it does.
    0x05 Find(Str, Str) -> (Int, Int)
    /// The characters from one position up to another, which is left out. Stops
    /// the program if there are no such positions.
    0x06 Slice(Int, Int, Str) -> (Str)
    /// The parts of the first String between each appearance of the second one.
    /// Stops the program if that is empty.
    0x07 Split(Str, Str) -> (Strs)
    0x08 Chars(Str) -> (Strs)
    /// Puts Strings together, with another one between them.
    0x09 Join(Strs, Str) -> (Str)
    /// Leaves out white space at both ends.
    0x0a Trim(Str) -> (Str)
    0x0b ToUpper(Str) -> (Str)
    0x0c ToLower(Str) -> (Str)
    /// Puts the third String wherever the second one is in the first. Stops the
    /// program if the second one is empty.
    0x0d Replace(Str, Str, Str) -> (Str)
    /// The number that a String consists of, if it does and it fits.
    0x0e ParseInt(Str) -> (Int, Int)
    0x0f ParseFloat(Str) -> (Int, Float)
    0x10 ParseDecimal(Str) -> (Int, Int, Int)
    /// As in `2026-12-24`.
    0x11 ParseDate(Str) -> (Int, Int)
    /// As in `2026-12-24T09:30:00Z`, or with an offset such as `+03:00`.
    0x12 ParseTime(Str) -> (Int, Int)
    /// The digits of an Int whose highest bit is no sign.
    0x13 UIntToString(Int) -> (Str)
    /// The fewest digits that say which Float with 32 bits it is.
    0x14 Float32ToString(Float) -> (Str)
    /// As the first one.
    0x15 UIntToDecimal(Int) -> (Int, Int)

    // Bytes. Their positions count bytes.
    0x16 ByteCount(Bytes) -> (Int)
    /// The one at a position, from 0 to 255. Stops the program if there is none.
    0x17 ByteAt(Int, Bytes) -> (Int)
    0x18 BytesStartWith(Bytes, Bytes) -> (Bool)
    0x19 BytesEndWith(Bytes, Bytes) -> (Bool)
    /// Where the second ones first appear in the first ones, if they do.
    0x1a FindBytes(Bytes, Bytes) -> (Int, Int)
    /// As `Slice`.
    0x1b SliceBytes(Int, Int, Bytes) -> (Bytes)
    /// The first ones, and then the second ones.
    0x1c AddBytes(Bytes, Bytes) -> (Bytes)
    /// Those of a String in UTF-8.
    0x1d StringToBytes(Str) -> (Bytes)
    /// The String that these are in UTF-8, if they are.
    0x1e BytesToString(Bytes) -> (Int, Str)
    0x1f BytesToList(Bytes) -> (Ints)
    /// Only the lowest 8 bits of each Int count. The compiler allows no others.
    0x5c ListToBytes(Ints) -> (Bytes)
    /// The bytes of a value with a `Layout`: these numbers, one after the other, in this form. It has a letter
    /// for each, see `Number`. In front of it can be how many there are, as in `80H`, also for several in
    /// parentheses. For Floats, the List has their bits.
    0x5d PackNumbers(Str, Ints) -> (Bytes)
    0x5e FloatToBits(Float) -> (Int)

    // These stop the program if the result has too many digits before the point,
    // and when dividing by 0.
    0x20 DecimalAdd(Int, Int, Int, Int) -> (Int, Int)
    0x21 DecimalSub(Int, Int, Int, Int) -> (Int, Int)
    0x22 DecimalMul(Int, Int, Int, Int) -> (Int, Int)
    0x23 DecimalDiv(Int, Int, Int, Int) -> (Int, Int)
    0x24 DecimalRem(Int, Int, Int, Int) -> (Int, Int)
    0x25 DecimalNeg(Int, Int) -> (Int, Int)
    0x26 DecimalEq(Int, Int, Int, Int) -> (Bool)
    0x27 DecimalLt(Int, Int, Int, Int) -> (Bool)
    0x28 DecimalLe(Int, Int, Int, Int) -> (Bool)
    0x29 DecimalToString(Int, Int) -> (Str)
    /// Drops the fraction. Stops the program if the rest does not fit.
    0x2a DecimalToInt(Int, Int) -> (Int)
    0x2b DecimalToFloat(Int, Int) -> (Float)
    0x2c IntToDecimal(Int) -> (Int, Int)
    /// The last argument says how many digits to keep behind the point. The
    /// program stops if a Decimal cannot have that many.
    0x2d DecimalRound(Int, Int, Int) -> (Int, Int)
    0x2e DecimalRoundEven(Int, Int, Int) -> (Int, Int)
    0x2f DecimalRoundDown(Int, Int, Int) -> (Int, Int)

    // A Date is the number of days since 1970-01-01, a Time the microseconds
    // since then in UTC, and a Duration a number of microseconds. The program
    // stops if a result is not in the years 1 to 9999.
    /// Of a year, a month and a day. Stops the program if there is no such day.
    0x30 NewDate(Int, Int, Int) -> (Int)
    0x31 DateYear(Int) -> (Int)
    0x32 DateMonth(Int) -> (Int)
    0x33 DateDay(Int) -> (Int)
    /// From 1 for Monday up to 7 for Sunday.
    0x34 DateWeekday(Int) -> (Int)
    0x35 DateAddDays(Int, Int) -> (Int)
    /// The last day of the month if the same one does not exist.
    0x36 DateAddMonths(Int, Int) -> (Int)
    0x37 DateAddYears(Int, Int) -> (Int)
    /// How many days from the first Date to the second one.
    0x38 DaysUntil(Int, Int) -> (Int)
    /// The Time at which a Date starts.
    0x39 DateStart(Int) -> (Int)
    0x3a DateToString(Int) -> (Str)

    /// What the clock shows.
    0x40 Now() -> (Int)
    0x41 TimeDate(Int) -> (Int)
    0x42 TimeHour(Int) -> (Int)
    0x43 TimeMinute(Int) -> (Int)
    0x44 TimeSecond(Int) -> (Int)
    0x45 TimeMicrosecond(Int) -> (Int)
    /// A Time and a Duration.
    0x46 TimeAdd(Int, Int) -> (Int)
    0x47 TimeSub(Int, Int) -> (Int)
    /// The Duration from the second Time until the first one.
    0x48 TimeDifference(Int, Int) -> (Int)
    /// From seconds since the start of 1970, and back.
    0x49 UnixToTime(Int) -> (Int)
    0x4a TimeToUnix(Int) -> (Int)
    0x4b TimeToString(Int) -> (Str)
    0x4c DurationToString(Int) -> (Str)

    // A Json is an enum with the variants null, Bool, number (a Decimal), String,
    // list and object. The registers of other variants hold zeros, empty Strings
    // and empty collections.
    /// Gives a Result: 0 and the Json, or 1 and what is wrong with the text.
    0x50 ParseJson(Str) -> (Int, Int, Bool, Int, Int, Str, JsonList, JsonMap)
    0x51 JsonToString(Int, Bool, Int, Int, Str, JsonList, JsonMap) -> (Str)
    /// The field with a name, if it is an object that has one.
    0x52 JsonGet(Int, Bool, Int, Int, Str, JsonList, JsonMap, Str)
        -> (Int, Int, Bool, Int, Int, Str, JsonList, JsonMap)
    // What is in it, if it is that variant.
    0x53 JsonBool(Int, Bool, Int, Int, Str, JsonList, JsonMap) -> (Int, Bool)
    /// Only if it is a whole number that fits.
    0x54 JsonInt(Int, Bool, Int, Int, Str, JsonList, JsonMap) -> (Int, Int)
    0x55 JsonFloat(Int, Bool, Int, Int, Str, JsonList, JsonMap) -> (Int, Float)
    0x56 JsonDecimal(Int, Bool, Int, Int, Str, JsonList, JsonMap) -> (Int, Int, Int)
    0x57 JsonString(Int, Bool, Int, Int, Str, JsonList, JsonMap) -> (Int, Str)
    0x58 JsonArray(Int, Bool, Int, Int, Str, JsonList, JsonMap) -> (Int, JsonList)
    0x59 JsonObject(Int, Bool, Int, Int, Str, JsonList, JsonMap) -> (Int, JsonMap)
    /// The Decimal with the digits that a Float is shown with. Stops the program if there
    /// is none.
    0x5a FloatDigits(Float) -> (Int, Int)

    /// How many elements of a List with so many are from one position up to another, which is
    /// left out. Stops the program if there are no such positions.
    0x5b PartOfList(Int, Int, Int) -> (Int)

    // Files, by their path. These give a Result: 0 and the value, or 1 and what went
    // wrong. That is an enum with the variants not found, not allowed, not text, and
    // failed, which has a String.
    0x60 ReadFile(Str) -> (Int, Int, Str, Str)
    /// Makes a file, or replaces what is in it. Gives its size in bytes, as does the
    /// next one.
    0x61 WriteFile(Str, Str) -> (Int, Int, Str)
    0x62 AppendFile(Str, Str) -> (Int, Int, Str)
    /// The names of everything in a folder.
    0x63 ListFolder(Str) -> (Int, Int, Strs, Str)
    /// Whether there was such a file.
    0x64 RemoveFile(Str) -> (Int, Bool, Int, Str)
    0x65 FileErrorToString(Int, Str) -> (Str)
    /// The value of an environment variable, if there is one. That is an Option.
    0x66 GetVariable(Str) -> (Int, Str)
    /// What somebody has written after the name of the program to start it.
    0x67 Arguments() -> (Strs)
    /// Makes a folder, and those around it. Gives a Result: whether it was not there before.
    0x68 MakeFolder(Str) -> (Int, Bool, Int, Str)
    /// Waits for the next line that somebody types, or that another program writes. That is an
    /// Option, as there can be no more of them.
    0x69 ReadLine() -> (Int, Str)

    // The same for files that do not have to be text.
    0x6c ReadBytes(Str) -> (Int, Int, Bytes, Str)
    0x6d WriteBytes(Str, Bytes) -> (Int, Int, Str)
    0x6e AppendBytes(Str, Bytes) -> (Int, Int, Str)

    // How the program ends, for whoever has started it. The compiler calls these for a `main` with a
    // result.
    /// Stops the program if there is no such exit code.
    0x6a Exit(Int) -> ()
    /// Shows what went wrong.
    0x6b ExitWithError(Str) -> ()

    // HTTP. Headers are Pairs of a name and a value. A body is a String, or it is Bytes if it is no
    // text. The other one is empty.
    /// Takes requests from now on. This gets the port, how many bytes a body can have,
    /// how long an answer can take, and the host. Gives a Result: 0 and a number for
    /// this server, or 1 and what went wrong.
    0x70 Listen(Int, Int, Int, Str) -> (Int, Int, Str)
    /// Waits for a request to a server. Gives an Option with a number for it.
    0x71 NextRequest(Int) -> (Int, Int)
    /// Gives an Option with the method, the URL, the headers and the body of a request.
    /// Until it has a response, an error in this task ends only the request.
    0x72 TakeRequest(Int) -> (Int, Str, Str, Pairs, Str, Bytes)
    /// Answers a request with a status, headers and a body.
    0x73 GiveResponse(Int, Int, Pairs, Str, Bytes) -> ()
    /// Sends a request and waits for the answer. This gets how long to wait, and then
    /// the same parts as above. Gives a Result: 0 with the status, headers and body, or
    /// 1 and what went wrong. That is an enum with the variants not sent, no answer
    /// and bad answer, which all have a String.
    0x74 Exchange(Int, Str, Str, Pairs, Str, Bytes) -> (Int, Int, Int, Pairs, Str, Bytes, Str)
    /// Makes a String fit for a part of a URL.
    0x75 UrlEncode(Str) -> (Str)
    /// Whether a request with this method and URL is for this method and path.
    0x76 UrlFits(Str, Str, Str, Str) -> (Bool)
    0x77 UrlParts(Str) -> (Strs)
    /// The value for a name behind the `?`, if there is one.
    0x78 UrlQuery(Str, Str) -> (Int, Str)

    // Databases. These give a Result: 0 and what is wanted, or 1 and what went wrong. That is an
    // enum with the variants exists, not allowed, again, not sent, no answer and failed, which
    // all have a String.
    /// Opens the database in a file, and carries out the steps that it has not had.
    0x80 OpenDatabase(Str, Strs) -> (Int, Int, Link, Str)
    /// The same for a new one that is gone after the last reference to it.
    0x81 OpenMemory(Strs) -> (Int, Int, Link, Str)
    /// Carries out a query. This gets 0 if there should be no rows, 1 for all rows, or 2 for the
    /// first one, then the texts of the query, and the values between these. Gives how many rows
    /// were changed, whether that waits for a `CommitTransaction`, the names of the columns, the
    /// values of all rows, and the transaction to commit. The link can be that of a transaction.
    0x82 AskDatabase(Int, Link, Strs, Cells) -> (Int, Int, Bool, Int, Strs, Cells, Link, Str)
    /// Starts a transaction as soon as nobody else changes this database. It is undone when the
    /// last reference to it is gone.
    0x83 BeginTransaction(Link) -> (Int, Int, Link, Str)
    /// Keeps what a transaction has done, and ends it. Gives how many rows were changed, in the
    /// place of the kind of error.
    0x84 CommitTransaction(Link) -> (Int, Int, Str)
    /// Undoes a transaction, because the program cannot use what a query gave. All that comes
    /// afterwards fails for this reason.
    0x85 FailTransaction(Link, Str) -> ()
    /// The same as `OpenDatabase` for one on a server, which has a URL.
    0x86 ConnectDatabase(Str, Strs) -> (Int, Int, Link, Str)

    /// Stops the program, as the function with this name is in C. Only native programs can call it.
    0x90 InC(Str) -> ()
    /// The same for a function of Godot.
    0x9d InGodot(Str) -> ()

    // Raw memory. An address is the place of a byte, and never 0.

    /// Stops the program if this is no address.
    0x91 CheckAddress(Int) -> ()
    /// The address that is this many elements away, and how large each of them is. Stops the program if there
    /// is none.
    0x92 MoveAddress(Int, Int, Int) -> (Int)
    /// Reads a number at an address. The second Int is the letter of its form, see `Number`.
    0x93 LoadWhole(Int, Int) -> (Int)
    0x94 LoadFloat(Int, Int) -> (Float)
    /// Writes a number: where, its form, and the number.
    0x95 StoreWhole(Int, Int, Int) -> ()
    0x96 StoreFloat(Int, Int, Float) -> ()
    /// Copies from one address to another: how many elements, and how large each of them is.
    0x97 CopyRaw(Int, Int, Int, Int) -> ()
    /// Repeats the element at an address, until there are this many. Then follows how large it is.
    0x98 RepeatRaw(Int, Int, Int) -> ()
    /// Memory for this many elements, and how large each of them is.
    0x99 AllocateRaw(Int, Int) -> (Int)
    0x9a FreeRaw(Int) -> ()
    /// This many bytes from an address on.
    0x9b LoadBytes(Int, Int) -> (Bytes)
    0x9c StoreBytes(Int, Bytes) -> ()

    // What a program without a system does itself, see `std/bare.cns`. In the VM, one of its tasks answers as the
    // device.

    /// Waits for an interrupt from the line with this number, unless there was one since the last call.
    0xa0 WaitForLine(Int) -> ()
    /// Reads 8, 16 or 32 bits from a port of the processor.
    0xa1 ReadPort(Int) -> (Int)
    0xa2 ReadPort16(Int) -> (Int)
    0xa3 ReadPort32(Int) -> (Int)
    /// Writes to a port: which one, and the number.
    0xa4 WritePort(Int, Int) -> ()
    0xa5 WritePort16(Int, Int) -> ()
    0xa6 WritePort32(Int, Int) -> ()
    /// Ends the program with all of its tasks, and stops the processor.
    0xa7 Halt() -> ()
    /// Makes the current task the device, and waits for the next thing that it has to do. This gets what it answered
    /// to the last one. Gives 0 if a moment passes, 1 if somebody reads a port and 2 if somebody writes to one,
    /// then which port, and the number.
    0xa8 NextAccess(Int) -> (Int, Int, Int)
    /// The device sends an interrupt on this line.
    0xa9 RaiseLine(Int) -> ()
    /// Says which function shows the text of `print`, by its number. The other one gives that as an Option.
    0xaa SetPrinter(Int) -> ()
    0xab GetPrinter() -> (Int, Int)

    // Calculations with Floats, see `floats.rs` in the VM.
    0xb0 FloatAbs(Float) -> (Float)
    0xb1 FloatSqrt(Float) -> (Float)
    0xb2 FloatFloor(Float) -> (Float)
    0xb3 FloatCeil(Float) -> (Float)
    /// The nearest whole number. In the middle, this is the one further away from 0.
    0xb4 FloatRound(Float) -> (Float)
    0xb5 FloatMin(Float, Float) -> (Float)
    0xb6 FloatMax(Float, Float) -> (Float)
    0xb7 FloatExp(Float) -> (Float)
    0xb8 FloatLn(Float) -> (Float)
    /// The first one to the power of the second one.
    0xb9 FloatPow(Float, Float) -> (Float)
    // All angles are in radians.
    0xba FloatSin(Float) -> (Float)
    0xbb FloatCos(Float) -> (Float)
    0xbc FloatTan(Float) -> (Float)
    0xbd FloatAsin(Float) -> (Float)
    0xbe FloatAcos(Float) -> (Float)
    0xbf FloatAtan(Float) -> (Float)
    /// The angle of a point: its y, and its x.
    0xc0 FloatAtan2(Float, Float) -> (Float)
    /// Its 64 bits, which are the same for every NaN. `FloatToBits` keeps those of a NaN as they are, for Bytes.
    0xc1 FloatBits(Float) -> (Int)
    /// The Float with these bits.
    0xc2 FloatFromBits(Int) -> (Float)
}

/// What a program can do to the world outside of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Effect {
    Files,
    Network,
    Databases,
    Environment,
    /// Whatever C does.
    Raw,
    /// Reads what somebody types. This is for whoever runs the program to decide, so no package needs to be allowed
    /// to do it. But without a system there is nobody.
    Input,
    /// Uses the processor in a way that only a program without a system can. The next one is only for the VM.
    Processor,
    Device,
}

impl Effect {
    /// Those that a package can be allowed.
    pub const ALL: [Effect; 5] = [
        Effect::Files,
        Effect::Network,
        Effect::Databases,
        Effect::Environment,
        Effect::Raw,
    ];
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Effect::Files => "fs",
            Effect::Network => "net",
            Effect::Databases => "sql",
            Effect::Environment => "env",
            Effect::Raw => "raw",
            Effect::Input => "input",
            Effect::Processor => "processor",
            Effect::Device => "device",
        })
    }
}

impl Native {
    /// None for what reaches only whoever runs the program, such as the clock, and for `InC` and `InGodot`, which do nothing.
    pub fn effects(self) -> &'static [Effect] {
        use Native::*;
        match self {
            ReadFile | WriteFile | AppendFile | ReadBytes | WriteBytes | AppendBytes
            | ListFolder | RemoveFile | MakeFolder => &[Effect::Files],
            Listen | NextRequest | TakeRequest | GiveResponse | Exchange => &[Effect::Network],
            OpenDatabase => &[Effect::Files, Effect::Databases],
            ConnectDatabase => &[Effect::Network, Effect::Databases],
            OpenMemory | AskDatabase | BeginTransaction | CommitTransaction | FailTransaction => {
                &[Effect::Databases]
            }
            GetVariable | Arguments => &[Effect::Environment],
            LoadWhole | LoadFloat | StoreWhole | StoreFloat | CopyRaw | RepeatRaw | AllocateRaw
            | FreeRaw | LoadBytes | StoreBytes => &[Effect::Raw],
            _ if self.is_port() => &[Effect::Raw],
            _ => &[],
        }
    }

    /// What it needs besides that. This is no effect of a package, but not every program has it.
    pub fn needs(self) -> Option<Effect> {
        match self {
            Native::ReadLine => Some(Effect::Input),
            Native::WaitForLine | Native::Halt => Some(Effect::Processor),
            Native::NextAccess | Native::RaiseLine => Some(Effect::Device),
            _ => self.is_port().then_some(Effect::Processor),
        }
    }

    /// Whether this uses a port of the processor.
    pub fn is_port(self) -> bool {
        use Native::*;
        matches!(
            self,
            ReadPort | ReadPort16 | ReadPort32 | WritePort | WritePort16 | WritePort32
        )
    }

    /// Whether this only calculates with Floats. Then it always has a result.
    pub fn calculates(self) -> bool {
        use Native::*;
        matches!(
            self,
            FloatAbs
                | FloatSqrt
                | FloatFloor
                | FloatCeil
                | FloatRound
                | FloatMin
                | FloatMax
                | FloatExp
                | FloatLn
                | FloatPow
                | FloatSin
                | FloatCos
                | FloatTan
                | FloatAsin
                | FloatAcos
                | FloatAtan
                | FloatAtan2
        )
    }

    /// Whether it matters which task calls this first, although none has to wait. Then others can have their turn
    /// before it. Not for raw memory: what a driver does there must not be interrupted.
    pub fn takes_turns(self) -> bool {
        let mut effects = self.effects().iter();
        !self.can_wait() && effects.any(|effect| *effect != Effect::Raw)
    }

    /// Whether a task can have to wait for this, while others go on.
    pub fn can_wait(self) -> bool {
        let mut effects = self.effects().iter();
        matches!(
            self,
            Native::ReadLine | Native::WaitForLine | Native::NextAccess
        ) || effects.any(|effect| matches!(effect, Effect::Network | Effect::Databases))
    }
}

impl fmt::Display for Native {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_have_words_before_objects() {
        for native in Native::ALL {
            for types in [native.params(), native.results()] {
                assert!(
                    types.is_sorted_by_key(|kind| kind.is_object()),
                    "{native}: {types:?}"
                );
            }
        }
    }
}
