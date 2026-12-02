use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn reverse_reads_both_positions_before_writing_and_moves_holes() {
    check(
        r#"
        let log = '';
        const input = Object.create({
          get 0() { log += 'l'; this[4] = 'updated'; return 'left'; },
          set 0(value) { log += value; }
        });
        input.length = 5;
        input[4] = 'right';
        input[1] = 'middle';
        const returned = Array.prototype.reverse.call(input);
        returned === input && log === 'lupdated' && input[4] === 'left' &&
          input[3] === 'middle' && !(1 in input) && !(2 in input)
        "#,
    );
}

#[test]
fn unshift_moves_indices_from_the_end_and_sets_length_even_without_arguments() {
    check(
        r#"
        const input = [1, , 3];
        let log = '';
        const empty = { get length() { log += 'g'; return 5; },
                        set length(value) { log += value; } };
        const unchanged = Array.prototype.unshift.call(empty);
        const length = input.unshift('first', 'second');
        unchanged === 5 && log === 'g5' && length === 5 && input.length === 5 &&
          input[0] === 'first' && input[1] === 'second' && input[2] === 1 &&
          !(3 in input) && input[4] === 3
        "#,
    );
}

#[test]
fn shift_reads_the_first_value_and_moves_holes_and_inherited_indices() {
    check(
        r#"
        let order = '';
        const items = Object.create({
            get 0() { order += '0'; return 'head'; },
            set 0(value) { order += value; },
            get 1() { order += '1'; return 'next'; }
        });
        items.length = 4;
        items[3] = 'end';
        const result = Array.prototype.shift.call(items);
        const array = [, 'first', , 'last'];
        const empty = {
            get length() { order += 'l'; return 0; },
            set length(value) { order += value; }
        };
        result === 'head' && order === '01next'
            && items.length === 3 && items[2] === 'end' && !(3 in items)
            && array.shift() === undefined && array.length === 3
            && array[0] === 'first' && !(1 in array) && array[2] === 'last'
            && Array.prototype.shift.call(empty) === undefined
            && order === '01nextl0'
        "#,
    );
}
