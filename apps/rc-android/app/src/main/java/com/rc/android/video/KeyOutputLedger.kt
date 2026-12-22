package com.rc.android.video

/** Only an exact output PTS from this codec/surface lifetime can discharge a key ticket.
 * Inputs, cached-key replays, later P-frames and duplicate callbacks are not confirmations. */
internal class KeyOutputLedger {
    private val pending = LinkedHashMap<Long, Long>()

    @Synchronized fun record(pts: Long, ticket: Long) {
        if (pts <= 0 || ticket == 0L) return
        pending[pts] = ticket
        if (pending.size > 16) pending.remove(pending.keys.first())
    }

    @Synchronized fun take(pts: Long): Long? = pending.remove(pts)

    @Synchronized fun clear() = pending.clear()
}
