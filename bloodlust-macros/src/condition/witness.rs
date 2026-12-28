//! A bounded search in the compiler, using the same typed expression as the live guard

use proc_macro2::{Ident, Span, TokenStream};
use quote::{quote, quote_spanned};
use syn::Type;

use super::{Evaluation, Node, Scalar, Scope, Term, scalar, ungroup};

const ATTEMPTS: usize = 256;

/// The driver reads the resulting string from the constant:
/// - `"(...)"` when a valid input was found
/// - `"unsupported:<name>"` when a parameter is not covered by the search
/// - `""` when the bounded search found no valid input
pub(super) fn search(tool: &Ident, scope: &Scope<'_>, term: &Term, arity: usize) -> TokenStream {
    // the expression scope skips receivers, but an example must cover every argument
    let search = if scope.args.len() != arity {
        quote!("unsupported:self")
    } else {
        match candidates(scope, term) {
            Ok(tokens) => tokens,
            Err(name) => {
                let marker = format!("unsupported:{name}");
                quote!(#marker)
            }
        }
    };
    quote_spanned!(Span::mixed_site()=>
        #[#tool::witness]
        const __BLOODLUST_INPUT: &__bloodlust_std::primitive::str = #search;
    )
}

fn candidates(scope: &Scope<'_>, term: &Term) -> Result<TokenStream, String> {
    let predicate = term.predicate(Evaluation::Constant);
    let mut literals = vec![0, 1];
    collect(term, &mut literals);
    let mut names = Vec::new();
    let mut domains = Vec::new();
    let mut ordered: Vec<_> = scope.args.iter().collect();
    ordered.sort_by_key(|(_, arg)| arg.position);
    // cap the number of generated tokens as well as the work of constant evaluation
    if let Some((ninth, _)) = ordered.get(8) {
        return Err((*ninth).clone());
    }
    for (name, arg) in ordered {
        let (label, ty, slice) = match arg.ty {
            Type::Reference(r)
                if r.mutability.is_none() && matches!(ungroup(&r.elem), Type::Slice(_)) =>
            {
                (format!("{name}.len()"), Scalar::Int("usize"), true)
            }
            ty => match scalar(ty) {
                Some(ty) => (name.clone(), ty, false),
                None => return Err(name.clone()),
            },
        };
        let mut values = domain(ty, slice, &literals);
        if !scope.snapshots.contains_key(name) {
            values.truncate(1);
            // only reads in the guard check a primitive name against its actual type.
            // For an unused scalar the driver permits only bool and integers, even
            // when a type alias hides which one, so its default is always available
            if !slice {
                values[0].0 = "Default::default()".into();
            }
        }
        names.push(&arg.snapshot);
        domains.push((label, values));
    }
    let lengths: Vec<usize> = domains.iter().map(|(_, values)| values.len()).collect();
    let rows = tuples(&lengths, ATTEMPTS).into_iter().map(|indexes| {
        let mut labels = Vec::new();
        let mut cells = Vec::new();
        for ((label, values), index) in domains.iter().zip(indexes) {
            let (text, value) = &values[index];
            labels.push(format!("{label} = {text}"));
            cells.push(value);
        }
        let description = format!("({})", labels.join(", "));
        quote!((#description, #(#cells,)*))
    });
    Ok(quote_spanned!(Span::mixed_site()=> 'bloodlust_search: {
        let __bloodlust_rows = [#(#rows),*];
        let mut __bloodlust_index = 0;
        while __bloodlust_index < __bloodlust_rows.len() {
            let (__bloodlust_label, #(#names,)*) = __bloodlust_rows[__bloodlust_index];
            if #predicate {
                break 'bloodlust_search __bloodlust_label;
            }
            __bloodlust_index += 1;
        }
        ""
    }))
}

fn tuples(lengths: &[usize], limit: usize) -> Vec<Vec<usize>> {
    fn fill(
        lengths: &[usize],
        remaining: usize,
        current: &mut Vec<usize>,
        out: &mut Vec<Vec<usize>>,
        limit: usize,
    ) {
        if out.len() >= limit {
            return;
        }
        let Some((&first, rest)) = lengths.split_first() else {
            if remaining == 0 {
                out.push(current.clone());
            }
            return;
        };
        let max_rest: usize = rest.iter().map(|n| n.saturating_sub(1)).sum();
        let start = remaining.saturating_sub(max_rest);
        let end = remaining.min(first.saturating_sub(1));
        for value in start..=end {
            current.push(value);
            fill(rest, remaining - value, current, out, limit);
            current.pop();
            if out.len() >= limit {
                return;
            }
        }
    }

    if lengths.contains(&0) {
        return Vec::new();
    }
    let max_sum: usize = lengths.iter().map(|n| n.saturating_sub(1)).sum();
    let mut out = Vec::new();
    let mut current = Vec::with_capacity(lengths.len());
    for sum in 0..=max_sum {
        fill(lengths, sum, &mut current, &mut out, limit);
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn collect(term: &Term, values: &mut Vec<u128>) {
    if values.len() >= 32 {
        return;
    }
    match &term.kind {
        Node::Integer(n) => values.push(*n),
        Node::Value(_) => (),
        Node::Not(t) | Node::From(t) | Node::Negate(t) => collect(t, values),
        Node::Binary(_, a, _, b) | Node::Arithmetic(_, a, b) => {
            collect(a, values);
            collect(b, values);
        }
    }
}

fn domain(ty: Scalar, slice: bool, literals: &[u128]) -> Vec<(String, TokenStream)> {
    let Scalar::Int(name) = ty else {
        return vec![
            ("false".into(), quote!(false)),
            ("true".into(), quote!(true)),
        ];
    };
    // the executable reader supports only x86-64. Keep slice examples small enough
    // to construct even for the largest primitive element type
    let width = name[1..].parse::<u32>().unwrap_or(64);
    let signed = name.starts_with('i');
    let max = if slice {
        1_048_576
    } else {
        u128::MAX >> (128 - width + u32::from(signed))
    };
    let primitive = ty.primitive();
    let mut values = Vec::new();
    for &literal in literals.iter().chain([max].iter()) {
        for n in [
            literal,
            literal.saturating_sub(1),
            literal.saturating_add(1),
        ] {
            for negative in [false, true] {
                if negative && (!signed || n == 0 || n > max + 1) || !negative && n > max {
                    continue;
                }
                let text = if negative {
                    format!("-{n}")
                } else {
                    n.to_string()
                };
                if !values.iter().any(|(old, _)| old == &text) {
                    let bits = if negative { n.wrapping_neg() } else { n };
                    values.push((text, quote!((#bits as #primitive))));
                }
            }
        }
    }
    values
}
