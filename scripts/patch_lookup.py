import re

p = 'crates/victory-gpu/src/shadow.rs'
s = open(p, encoding='utf-8', errors='replace').read()

start_marker = 'fn lookup(address: u64, len: u64, any: bool) -> Option<Arc<Shadow>> {'
i = s.find(start_marker)
assert i > 0, 'start not found'
end_marker = '\n    entry.shadow.clone()\n}\n'
j = s.find(end_marker, i)
assert j > 0, 'end not found'
j_end = j + len(end_marker)

new = '''fn lookup(address: u64, len: u64, any: bool) -> Option<Arc<Shadow>> {
    let end = address.checked_add(len.max(1))?;
    // The lock is held only to look up and to store. Making the copy is driver
    // work - a D3D12 resource, and with `cards` a second one in the card's
    // memory - and holding `buffers` across it stalled every other thread that
    // asked for a copy. Measured 2026-12-02 (`guard-150300`): the frame thread
    // stopped for 21 s with the last crumb at `card copy: after`, `in_flight=0
    // making=0`, and then died on `+0x23cf683`.
    let (key, len) = {
        let map = buffers();
        let key = map
            .range(..=(address, usize::MAX))
            .rev()
            .take(64)
            .find(|(_, e)| e.end >= end)
            .map(|(k, _)| *k);
        let Some(key) = key else {
            drop(map);
            return loose(address, end, len <= 1, any);
        };
        match map.get(&key) {
            None => return None,
            Some(entry) => {
                if let Some(shadow) = &entry.shadow {
                    return Some(shadow.clone());
                }
                (key, entry.end - key.0)
            }
        }
    };
    let size = len.next_multiple_of(1 << 16);
    // In place, if asked for and the memory can be opened
    // (`crate::inplace::place_for`): the buffer is the title's own memory. Not
    // the big ones `cards` puts in the card's memory: those are read too often
    // to stay in the PC's.
    let big = cards() && size >= card_limits().0;
    // `VICTORY_INPLACE_BIG_MB` was tried here (2026-11-26) and does nothing: the
    // big buffers lie in the title's page pool, and `inplace::place_for` turns
    // down view memory outright (`cover(...) != Cover::None`), so `title
    // buffers` stayed at the same 29 MB with the switch at 512 MB. Reverted.
    if !big && let Some(placed) = crate::inplace::place_for(key.0, len, false) {
        let shadow = Arc::new(Shadow::placed(placed, key.0, len, false));
        return store(key, shadow);
    }
    let (buffer, data) = host()?.shared_buffer(size)?;
    crate::host::name(&buffer, || format!("title buffer {:#x}+{len:#x}", key.0));
    crate::watch::crumb(12);
    // A big one, with `cards`: shaders get a buffer in the card's own memory,
    // and the one just made is the CPU's side.
    let (buffer, card) = match card_for(size) {
        Some(on_card) => {
            crate::watch::crumb(8);
            crate::host::name(&on_card, || format!("title buffer {:#x}+{len:#x} on the card", key.0));
            tracing::info!(
                start = format_args!("{:#x}", key.0),
                len,
                "a buffer's host copy is in the card's memory"
            );
            let card = Card {
                staging: buffer,
                before: Mutex::default(),
                dirty: Mutex::default(),
                sent: Mutex::default(),
                size,
                me: std::sync::OnceLock::new(),
            };
            (on_card, Some(card))
        }
        None => (buffer, None),
    };
    placed_count(size, card.is_some());
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    if len >= 16 << 20 {
        tracing::info!(
            start = format_args!("{:#x}", key.0),
            len,
            "large buffer copied to the host"
        );
    } else {
        tracing::debug!(
            start = format_args!("{:#x}", key.0),
            len,
            "buffer copied to the host"
        );
    }
    let mut shadow = Shadow::new(buffer, data, gpu, key.0, len);
    shadow.card = card;
    let shadow = Arc::new(shadow);
    if let Some(card) = &shadow.card {
        let _ = card.me.set(Arc::downgrade(&shadow));
        CARDED.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&shadow));
    }
    crate::watch::crumb(9);
    store(key, shadow)
}

/// Puts a copy made outside the lock into the table, and answers the one that
/// is there: another thread may have made the same one while this one was
/// making it, and then its copy is the one every reader must share.
fn store(key: (u64, usize), shadow: Arc<Shadow>) -> Option<Arc<Shadow>> {
    let mut map = buffers();
    let slot = map.get_mut(&key)?;
    if let Some(there) = &slot.shadow {
        return Some(there.clone());
    }
    slot.shadow = Some(shadow.clone());
    Some(shadow)
}
'''

s = s[:i] + new + s[j_end:]
open(p, 'w', encoding='utf-8', errors='replace').write(s)
print('replaced; new length', len(s))