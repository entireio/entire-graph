use super::*;

pub(super) fn rules(language: &str) -> Rules {
    Rules {
        finish: (language == "Lua").then_some(lua_function_containers),
        ..Rules::default()
    }
}

// Walk just the function spans in source order. Preserve symbol order,
// duplicate ordinals and explicit table ownership.
pub(super) fn lua_function_containers(
    entities: &[Entity],
    symbols: &mut [Symbol],
    tables: &HashMap<usize, usize>,
    containers: &mut HashMap<usize, SharedText>,
) {
    let mut functions: Vec<_> = (0..symbols.len())
        .filter(|&i| symbols[i].kind == "function")
        .collect();
    functions.sort_unstable_by_key(|&i| symbols[i].source_start_byte);
    let mut open = Vec::<usize>::new();
    for i in functions {
        while open.last().is_some_and(|&j| {
            symbols[j].source_start_byte >= symbols[i].source_start_byte
                || symbols[j].source_end_byte <= symbols[i].source_end_byte
        }) {
            open.pop();
        }
        let owner = match entities[i].lua_owner {
            Some(at) => tables.get(&at),
            None if parent(&symbols[i].qualified_name).is_none()
                && symbols[i].container_id.is_empty() =>
            {
                open.last()
            }
            None => None,
        };
        if let Some(&j) = owner {
            symbols[i].container_id = containers
                .entry(j)
                .or_insert_with(|| symbols[j].id.as_str().into())
                .clone();
        }
        open.push(i);
    }
}
