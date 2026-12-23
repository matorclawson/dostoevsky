//! One writer publishes coherent pinned cuts. Only the frozen cut may be
//! installed on disk. A dropped active suffix is replayed from the journal.
use super::*;
const CAP: usize = 16 << 20;
type Job = std::thread::JoinHandle<Result<(LiveCut, u64)>>;
pub(super) struct Buffer {
    pub(super) view: LiveCut,
    durable: Arc<LiveCut>,
    job: Option<Job>,
    key_job: Option<store::levels::KeyJob>,
    pub(super) split: bool,
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    trim: bool,
    coalesce: bool,
    pending_charge: Option<usize>,
    frozen: usize,
    charge: usize,
    pub(super) replay: usize,
    pub(super) flushes: usize,
    pub(super) frames: usize,
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    trace: [u64; 9],
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    settle: [u64; 3],
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    defer429: bool,
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    detail4211: Option<Vec<[u64; 12]>>,
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    plan4210: Option<(usize, usize, Vec<[u64; 5]>)>,
}
impl Drop for Buffer {
    fn drop(&mut self) {
        if let Some(j) = self.key_job.take() {
            let _ = j.join();
        }
        if let Some(job) = self.job.take() {
            let _ = job.join();
        }
    }
}
impl Buffer {
    pub(super) fn new(base: Arc<LiveCut>, operands: bool) -> Self {
        let mut view = base.fork();
        view.operands |= operands;

        Self {
            view,
            durable: base,
            job: None,
            key_job: None,
            split: false,
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            trim: false,
            coalesce: false,
            pending_charge: None,
            frozen: 0,
            charge: 0,
            replay: 0,
            flushes: 0,
            frames: 0,
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            trace: [0; 9],
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            settle: [0; 3],
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            defer429: false,
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            detail4211: None,
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            plan4210: None,
        }
    }
    fn join(&mut self, w: &SegmentWriter, drain: bool) -> Result<()> {
        if let Some(job) = self.job.take() {
            #[cfg(test)]
            let wait = Instant::now();
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            let joined = std::time::Instant::now();
            let (next, _sync) = job.join().map_err(|_| bad())??;
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            {
                self.trace[4] += joined.elapsed().as_nanos() as u64;
                self.trace[5] += _sync;
            }
            #[cfg(test)]
            pipeline::add(8, wait.elapsed().as_nanos() as u64);
            self.view.mem.drain(..self.frozen);
            #[cfg(all(test, target_env = "gnu"))]
            pipeline::trim_after_join();
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            if self.trim {
                unsafe extern "C" {
                    fn malloc_trim(pad: usize) -> i32;
                }
                // The thread-safe glibc call takes no pointers or ownership.
                unsafe {
                    malloc_trim(0);
                }
            }
            #[cfg(not(feature = "live-arena"))]
            if let Some(f) = &mut self.view.mask {
                Arc::make_mut(f).retire(self.frozen)
            }
            self.frozen = 0;
            self.pending_charge = None;
            self.durable = Arc::new(next);
        }
        if self.split {
            while let Some(levels) = self.durable.levels.as_ref() {
                if self.key_job.is_none() {
                    self.key_job = levels.schedule(&w.root, self.durable.cache.clone())?;
                }
                let Some(j) = &self.key_job else { break };
                if !drain && !levels.pressure() && !j.is_finished() {
                    break;
                }
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                let key_clock = std::time::Instant::now();
                let edit = self.key_job.take().unwrap().join().map_err(|_| bad())??;
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                {
                    self.settle[0] += key_clock.elapsed().as_nanos() as u64;
                }
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                let install = std::time::Instant::now();
                let mut next = self.durable.fork();
                next.levels = Some(Arc::new(edit.apply(&w.root, levels)?));
                // A fresh serial needs a corresponding data run in DLIVE013.
                // This namespace is outside all user keys.
                let mut marker = Some((vec![0], vec![1]));
                next.write_run(&w.root, 0, 1, || Ok(marker.take()))?;
                next.save(&w.root, &self.durable)?;
                self.durable = Arc::new(next);
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                {
                    self.settle[1] += install.elapsed().as_nanos() as u64;
                }
            }
        }
        let mut slot = Some(self.durable.clone());
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let service = std::time::Instant::now();
        let mut _defer = false;
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        if self.defer429
            && slot.as_ref().is_some_and(|cut| cut.runs.len() <= 12)
            && w.delta_job.lock().unwrap().is_none()
        {
            _defer = true;
        }
        if !_defer {
            w.service_delta(&mut slot, drain)?;
        }
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        {
            self.settle[2] += service.elapsed().as_nanos() as u64;
        }
        self.durable = slot.ok_or_else(bad)?;
        self.view.levels = self.durable.levels.clone();
        self.view.forward = self.durable.forward.clone();
        self.view.runs = self.durable.runs.clone();
        self.view.serial = self.view.serial.max(self.durable.serial);
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn durable_count(&self) -> u64 {
        self.durable.head.count
    }
    #[cfg(test)]
    pub(super) fn request_rotation(&mut self, w: &SegmentWriter) -> Result<()> {
        if self.job.as_ref().is_none_or(|j| j.is_finished()) {
            self.freeze(w)?;
        }
        Ok(())
    }
    pub(super) fn freeze(&mut self, w: &SegmentWriter) -> Result<()> {
        if self.charge == 0 {
            return Ok(());
        }
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let frozen4211 = std::time::Instant::now();
        #[cfg(test)]
        let start = Instant::now();
        self.join(w, false)?;
        #[cfg(test)]
        pipeline::add(3, start.elapsed().as_nanos() as u64);
        let mut next = self.view.fork();
        if let Some(l) = &mut next.levels {
            Arc::make_mut(l).split = self.split;
        }
        let table = std::mem::take(&mut next.mem);
        #[cfg(not(feature = "live-arena"))]
        {
            next.mask = None;
        }
        self.frozen = table.len();
        let old = self.durable.clone();
        let root = w.root.clone();
        self.job = Some(
            std::thread::Builder::new()
                .name("live-flush".into())
                .spawn(move || {
                    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                    disk::LIVE_SYNC.set(Some(0));
                    #[cfg(feature = "lab-heap")]
                    let _tag = crate::heap4213::enter(5);
                    let mut iter = packed::Merge::new(&table);
                    let n = table.iter().map(|b| b.len() as u64).sum();
                    next.append_sorted(&root, n, || iter.read())?;
                    next.save(&root, &old)?;
                    #[allow(unused_mut, unused_assignments)]
                    let mut ns = 0;
                    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                    {
                        ns = disk::LIVE_SYNC.take().unwrap_or(0);
                    }
                    Ok((next, ns))
                })
                .map_err(from_io)?,
        );

        self.view.serial = self.view.serial.checked_add(1).ok_or_else(limit)?;
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        {
            self.trace[3] = self.view.head.count;
        }
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        add4211(4, frozen4211);
        self.flushes += 1;
        self.charge = 0;
        self.replay = 0;
        Ok(())
    }
    pub(super) fn drain(&mut self, w: &SegmentWriter) -> Result<Arc<LiveCut>> {
        self.freeze(w)?;
        self.join(w, true)?;
        Ok(self.durable.clone())
    }
    // Reserve logical replay bytes before publishing. At most one frozen
    // table plus the active table. This excludes segment checkpoints.
    #[cfg(test)]
    pub(super) fn group_reserve(&mut self, w: &SegmentWriter, bytes: usize) -> Result<()> {
        if bytes > CAP / 2 {
            return Err(limit());
        }
        if self.replay + bytes > CAP / 2 {
            self.freeze(w)?
        }
        Ok(())
    }
    pub(super) fn reserve(&mut self, w: &SegmentWriter, docs: &[PreparedPut]) -> Result<usize> {
        let bytes = docs.iter().try_fold(0usize, |sum, p| {
            sum.checked_add(128 + p.0.key.len() + p.0.id.len() + p.0.value.as_ref().map_or(0, Vec::len))
                .ok_or_else(limit)
        })?;
        if bytes > CAP / 2 {
            return Err(limit());
        }
        if self.replay + bytes > CAP / 2 {
            self.freeze(w)?
        }
        Ok(bytes)
    }
    pub(super) fn apply(&mut self, w: &SegmentWriter, records: &[Record], bytes: &[u8], reserved: usize) -> Result<()> {
        let chain = w.view.read().unwrap().head.chain;
        self.apply_at(w, records, bytes, reserved, Some(chain))
    }
    pub(super) fn apply_at(
        &mut self,
        w: &SegmentWriter,
        records: &[Record],
        bytes: &[u8],
        reserved: usize,
        chain: Option<[u8; 32]>,
    ) -> Result<()> {
        self.apply_bound(
            w,
            records,
            bytes,
            reserved,
            chain,
            #[cfg(test)]
            None,
        )
    }
    pub(super) fn apply_bound(
        &mut self,
        w: &SegmentWriter,
        records: &[Record],
        bytes: &[u8],
        reserved: usize,
        chain: Option<[u8; 32]>,
        #[cfg(test)] direct: Option<&verified::VerifiedBatch>,
    ) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let fold4211 = std::time::Instant::now();
        // Fold in a private image so the previous generation can freeze
        // before the incoming rows are installed. No rows cross a cut.
        let mut next = self.view.fork();
        let mut c = Cursor::new(bytes);
        #[cfg(test)]
        let cpu = pipeline::cpu();
        #[cfg(test)]
        let fold = Instant::now();
        let rows = next.fold_records(
            records,
            |off| {
                let pos = c.pos;
                if c.u64()? != off {
                    c.pos = pos;
                    return None;
                }
                let n = c.u32()? as usize;
                self.frames += 1;
                c.take(n)
            },
            false,
            #[cfg(test)]
            direct,
        )?;
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        {
            let t = TIMES4211.get();
            let mut parts = t;
            parts[2] = (fold4211.elapsed().as_nanos() as u64).saturating_sub(t[0] + t[1]);
            TIMES4211.set(parts);
        }
        #[cfg(test)]
        pipeline::add(5, fold.elapsed().as_nanos() as u64);
        #[cfg(test)]
        if let Some(a) = cpu {
            if let Some(z) = pipeline::cpu() {
                pipeline::add(9, z.saturating_sub(a));
            }
        }
        #[cfg(not(feature = "live-arena"))]
        {
            next.mask = None;
        }
        if !c.finished() || chain.is_some_and(|v| next.head.chain != v) {
            return Err(bad());
        }
        #[cfg(test)]
        let start = Instant::now();

        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let pack4211 = (std::time::Instant::now(), TIMES4211.get()[4]);
        #[cfg(feature = "live-arena")]
        {
            if !packed::Batch::fits(self.view.mem.get(self.frozen).map(AsRef::as_ref), &rows, CAP) {
                self.freeze(w)?
            }
            let batch = packed::Batch::append(self.view.mem.get(self.frozen).map(AsRef::as_ref), rows, CAP)?;
            let size = batch.charge();
            #[cfg(test)]
            {
                pipeline::add(1, start.elapsed().as_nanos() as u64);
                pipeline::add(2, (size - self.charge) as u64);
            }
            self.view.mem.truncate(self.frozen);
            self.view.mem.push(Arc::new(batch));
            self.charge = size;
        }
        #[cfg(not(feature = "live-arena"))]
        {
            #[cfg(feature = "live-flat")]
            let batch = packed::Batch::pack_flat(rows, CAP)?;
            #[cfg(not(feature = "live-flat"))]
            let batch = packed::Batch::pack(rows, CAP)?;
            let size = batch.charge();
            #[cfg(test)]
            {
                pipeline::add(1, start.elapsed().as_nanos() as u64);
                pipeline::add(2, size as u64);
            }
            // Merge a disjoint group of 16 tiny writes once. Preserve operand
            // semantics via the same sorted merge used by durable flush.
            let n = self.view.mem.len();
            if self.coalesce
                && n >= self.frozen + 16
                && n >= 16
                && self.charge < 2 << 20
                && self.view.mem[n - 16..].iter().all(|b| b.charge() < 4096)
            {
                let mut rows = Rows::new();
                let mut merge = packed::Merge::new(&self.view.mem[n - 16..]);
                while let Some((k, v)) = merge.read()? {
                    rows.insert(k, v);
                }
                let combined = packed::Batch::pack(rows, CAP)?;
                self.view.mem.truncate(n - 16);
                self.view.mem.push(Arc::new(combined));
                self.charge = self.view.mem.iter().map(|b| b.charge()).sum();
                if self.view.mask.is_some() {
                    let mut mask = packed::Transposed::new();
                    for (i, b) in self.view.mem.iter().enumerate() {
                        mask.insert(i, b)
                    }
                    self.view.mask = Some(Arc::new(mask));
                }
            }
            if self.charge + size > CAP || self.view.mem.len() - self.frozen >= packed::MAX {
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                {
                    self.trace[if self.charge + size > CAP { 1 } else { 2 }] += 1;
                }
                self.freeze(w)?
            }
            let enabled = self.view.forward.as_ref().is_some_and(|f| f.hinted);
            #[cfg(test)]
            let enabled = enabled && std::env::var_os("PIPE_LEGACY_FILTER").is_none();
            if enabled {
                let filter = self
                    .view
                    .mask
                    .get_or_insert_with(|| Arc::new(packed::Transposed::new()));
                Arc::make_mut(filter).insert(self.view.mem.len(), &batch)
            }
            self.view.mem.push(Arc::new(batch));
            self.charge += size;
        }
        self.view.serial = self.view.serial.checked_add(1).ok_or_else(limit)?;
        self.view.head = next.head;
        self.view.debt = next.debt;
        self.view.last_id = next.last_id;

        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        {
            let mut a = TIMES4211.get();
            a[3] = (pack4211.0.elapsed().as_nanos() as u64).saturating_sub(a[4] - pack4211.1);
            TIMES4211.set(a);
        }
        self.replay += reserved;
        Ok(())
    }
}
/// Experimental exclusive owner. On an error reopen the journal and retry
/// with the same producer IDs. Readers can retain snapshots across flushes.
pub struct BufferedLive {
    pub(super) buffer: Buffer,
    pub(super) writer: SegmentWriter,
    arena: Vec<u8>,
    pub(super) failed: bool,
}
impl SegmentWriter {
    /// Start an exact-token projection or resume an exact root. Numeric
    /// roots require a separate journal rebuild before changing identity.
    pub fn into_exact_live(self, ctx: &Context) -> Result<BufferedLive> {
        self.exact_mode(ctx, false, false)
    }
    /// Experimental read-time settlement, with optional winner clustering.
    pub fn into_operand_live(self, ctx: &Context, clustered: bool) -> Result<BufferedLive> {
        self.exact_mode(ctx, true, clustered)
    }
    fn exact_mode(self, ctx: &Context, blind: bool, clustered: bool) -> Result<BufferedLive> {
        {
            let mut slot = self.delta.lock().unwrap();
            if slot.is_none() {
                *slot = Some(Arc::new(LiveCut::load(&self.root)?))
            }
            let old = slot.as_ref().ok_or_else(bad)?;
            if !old.exact || old.blind != blind || old.clustered != clustered {
                if old.serial != 0 || old.head.count != 0 {
                    return Err(bad());
                }
                let mut cut = old.fork();
                cut.exact = true;
                cut.blind = blind;
                cut.clustered = clustered;
                *slot = Some(Arc::new(cut));
            }
        }
        self.into_buffered_live(ctx)
    }
    /// Exact operand projection with immutable forward segments. Choose on a fresh projection.
    pub fn into_forward_live(self, ctx: &Context) -> Result<BufferedLive> {
        self.split_mode(ctx, false, false, false)
    }
    /// Immutable forward rows with disjoint key-state levels.
    pub fn into_leveled_live(self, ctx: &Context) -> Result<BufferedLive> {
        self.split_mode(ctx, true, false, false)
    }
    /// Experimental DLIVE012 with checked physical hints for scattered replacements.
    pub fn into_hinted_live(self, ctx: &Context) -> Result<BufferedLive> {
        self.split_mode(ctx, true, true, false)
    }
    /// DLIVE013. Experimental process-local pinning and incremental bitmap checkpoints.
    pub fn into_managed_live(self, ctx: &Context) -> Result<BufferedLive> {
        self.split_mode(ctx, true, true, true)
    }
    fn split_mode(self, ctx: &Context, leveled: bool, hinted: bool, managed: bool) -> Result<BufferedLive> {
        {
            let mut slot = self.delta.lock().unwrap();
            if slot.is_none() {
                *slot = Some(Arc::new(LiveCut::load(&self.root)?))
            }
            let old = slot.as_ref().ok_or_else(bad)?;
            if old
                .forward
                .as_ref()
                .is_some_and(|f| f.managed != managed || f.hinted != hinted || old.levels.is_some() != leveled)
            {
                return Err(bad());
            }
            if old.forward.is_none() {
                if old.serial != 0 || old.head.count != 0 {
                    return Err(bad());
                }
                let mut cut = old.fork();
                cut.blind = true;
                cut.exact = true;
                cut.forward = Some(if hinted {
                    {
                        let mut f = forward::Forward::hinted();
                        f.managed = managed;
                        Arc::new(f)
                    }
                } else {
                    Arc::default()
                });
                cut.levels = leveled.then(Arc::default);
                *slot = Some(Arc::new(cut));
            }
        }
        self.into_buffered_live(ctx)
    }
    #[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
    pub(in super::super) fn interactive(self, ctx: &Context) -> Result<BufferedLive> {
        let base = Arc::new(LiveCut::load(&self.root)?);
        let count = base.head.count;
        let head = {
            let v = self.view.read().unwrap();
            Snapshot {
                count: v.head.count,
                chain: v.head.chain,
            }
        };
        let gap = head.count.checked_sub(count).ok_or_else(bad)?;
        if gap >= 256 || base.semantic.is_none() {
            *self.delta.lock().unwrap() = Some(base);
            return self.into_managed_live(ctx);
        }
        let mut buffer = Buffer::new(base, true);

        if gap > 0 {
            let page = self.node.read_batch(
                ctx,
                &Partition::new(TOPIC, 0),
                count as i64,
                Limits {
                    records: 256,
                    bytes: 524288,
                },
                false,
            )?;
            let size = page
                .records
                .iter()
                .map(|r| 128 + r.key.len() + r.id.len() + r.value.get().map_or(0, |v| v.len()))
                .sum::<usize>();
            if page.records.len() as u64 != gap || size >= 524288 {
                *self.delta.lock().unwrap() = Some(buffer.durable.clone());
                return self.into_managed_live(ctx);
            }
            buffer.apply(&self, &page.records, &[], size)?;
        }
        if buffer.view.head.token() != head.token() {
            return Err(bad());
        }
        self.hints.lock().unwrap().take();
        Ok(BufferedLive {
            buffer,
            writer: self,
            arena: Vec::new(),
            failed: false,
        })
    }
    pub fn into_buffered_live(self, ctx: &Context) -> Result<BufferedLive> {
        let base = self.drain_delta(ctx)?;
        self.delta.lock().unwrap().take();
        self.hints.lock().unwrap().take();
        Ok(BufferedLive {
            buffer: Buffer::new(base, true),
            writer: self,
            arena: Vec::with_capacity(2 << 20),
            failed: false,
        })
    }
}
impl BufferedLive {
    /// Request process-wide glibc trimming on flush joins. This can also
    /// affect unrelated allocators in the host, so it is opt-in.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub fn with_glibc_trim(mut self) -> Self {
        self.buffer.trim = true;
        self
    }

    /// DLIVE014. Choose before the first write. Metadata is stored
    /// after the group directory, with an independent checksum per suffix.
    pub fn with_vertical_forward(mut self) -> Result<Self> {
        if self.buffer.view.head.count != 0
            || !self
                .buffer
                .view
                .forward
                .as_ref()
                .is_some_and(|f| f.managed && !f.accounted)
        {
            return Err(bad());
        }
        Arc::make_mut(self.buffer.view.forward.as_mut().ok_or_else(bad)?).vertical = true;
        let mut durable = self.buffer.durable.fork();
        Arc::make_mut(durable.forward.as_mut().ok_or_else(bad)?).vertical = true;
        self.buffer.durable = Arc::new(durable);
        Ok(self)
    }

    /// Opt in to staged key compaction for managed local stores. Requires
    /// exclusive ownership of the staging directory.
    pub fn with_background_keys(mut self) -> Result<Self> {
        if !self.buffer.view.forward.as_ref().is_some_and(|f| f.managed) {
            return Err(bad());
        }
        if !self.buffer.split {
            store::levels::sweep_stage(&self.writer.root)?;
        }
        self.buffer.split = true;
        Ok(self)
    }
    /// Experimental bounded pipeline for fresh contiguous batches. On any
    /// failure reopen and replay the journal. Earlier appends may be durable.
    pub fn publish_stream(
        &mut self,
        ctx: &Context,
        batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
    ) -> Result<()> {
        if self.failed {
            return Err(bad());
        }
        self.failed = true;
        overlap(&self.writer, ctx, &mut self.buffer, batches)?;
        self.flush_after_stream()
    }
    /// Lab observer runs on the sole publisher after contiguous native publication.
    /// Completion of this callback does not imply a durable live projection.
    #[cfg(feature = "experimental-v42")]
    pub fn observe_stream(
        &mut self,
        ctx: &Context,
        batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
        observer: impl FnMut(u64, [u8; 32]) + Send,
    ) -> Result<()> {
        if self.failed {
            return Err(bad());
        }
        self.failed = true;
        observed_overlap(
            &self.writer,
            ctx,
            &mut self.buffer,
            batches,
            observer,
            |_| {},
            true,
            false,
            true,
        )?;
        self.flush_after_stream()
    }
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    pub fn profiled_stream(
        &mut self,
        ctx: &Context,
        batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
        observer: impl FnMut(u64, [u8; 32]) + Send,
        report: impl FnMut([u64; 6]) + Send,
    ) -> Result<()> {
        if self.failed {
            return Err(bad());
        }
        self.failed = true;
        observed_overlap(
            &self.writer,
            ctx,
            &mut self.buffer,
            batches,
            observer,
            report,
            true,
            false,
            true,
        )?;
        self.flush_after_stream()
    }
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    pub fn measure427(
        &mut self,
        ctx: &Context,
        batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
        observer: impl FnMut(u64, [u8; 32]) + Send,
        mut report: impl FnMut([u64; 9]) + Send,
        capture: bool,
    ) -> Result<[std::time::Instant; 3]> {
        if self.failed {
            return Err(bad());
        }
        self.failed = true;
        observed_overlap(
            &self.writer,
            ctx,
            &mut self.buffer,
            batches,
            observer,
            |x| {
                let [a, b, c, d, e, f] = x;
                let [g, h, i] = super::super::DETAIL.get();
                report([a, b, c, d, e, f, g, h, i])
            },
            capture,
            false,
            true,
        )?;
        let joined = std::time::Instant::now();
        self.buffer.drain(&self.writer)?;
        let drained = std::time::Instant::now();
        self.writer.flush()?;
        self.failed = false;
        Ok([joined, drained, std::time::Instant::now()])
    }
    fn flush_after_stream(&mut self) -> Result<()> {
        let started = std::time::Instant::now();
        self.buffer.drain(&self.writer)?;
        let live = started.elapsed();
        self.writer.flush()?;
        if std::env::var_os("DOST_PROFILE").is_some() {
            eprintln!(
                "live_drain_ms={:.3} history_flush_ms={:.3}",
                live.as_secs_f64() * 1000.,
                (started.elapsed() - live).as_secs_f64() * 1000.
            );
        }
        self.failed = false;
        Ok(())
    }
    pub fn snapshot(&self) -> Result<Arc<LiveCut>> {
        if self.failed {
            return Err(bad());
        }
        Ok(Arc::new(self.buffer.view.fork()))
    }
    pub fn publish_batch(&mut self, ctx: &Context, items: Vec<PreparedPut>) -> Result<Vec<i64>> {
        if self.failed {
            return Err(bad());
        }
        self.failed = true;
        let reserved = self.buffer.reserve(&self.writer, &items)?;
        self.arena.clear();
        let mut h = hints::Hints::default();
        h.direct = Some(std::mem::take(&mut self.arena));
        *self.writer.hints.lock().unwrap() = Some(h);
        let mut records = Vec::new();
        let offsets = self.writer.publish_inner(ctx, items, Some(&mut records))?;
        self.arena = self
            .writer
            .hints
            .lock()
            .unwrap()
            .take()
            .and_then(|h| h.direct)
            .ok_or_else(bad)?;
        if records
            .iter()
            .enumerate()
            .all(|(i, r)| r.offset as u64 == self.buffer.view.head.count + i as u64)
            && self.buffer.view.head.count + records.len() as u64 == self.writer.view.read().unwrap().head.count
        {
            self.buffer.apply(&self.writer, &records, &self.arena, reserved)?;
        } else {
            // Duplicate IDs, mixed retries or an uncovered prefix need
            // verified journal replay, not a second application of effects.
            self.buffer.drain(&self.writer)?;
            let base = self.writer.drain_delta(ctx)?;
            self.writer.delta.lock().unwrap().take();
            let keep = self.buffer.coalesce;
            self.buffer = Buffer::new(base, true);
            self.buffer.coalesce = keep;
        }
        self.failed = false;
        Ok(offsets)
    }
    pub fn flush(&mut self) -> Result<()> {
        if self.failed {
            return Err(bad());
        }
        self.failed = true;
        let started = std::time::Instant::now();
        self.buffer.drain(&self.writer)?;
        let live = started.elapsed();
        self.writer.flush()?;
        if std::env::var_os("DOST_PROFILE").is_some() {
            eprintln!(
                "live_drain_ms={:.3} history_flush_ms={:.3}",
                live.as_secs_f64() * 1000.,
                (started.elapsed() - live).as_secs_f64() * 1000.
            );
        }
        self.failed = false;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn delta_frozen_and_active_visibility() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("live-overlap");
    let c = Context::background();
    let mut b = SegmentWriter::open(&root, &c)?.into_buffered_live(&c)?;
    b.publish_batch(&c, vec![put("one", "common before", 1), put("two", "common also", 1)])?;
    b.buffer.freeze(&b.writer)?;
    let frozen = b.snapshot()?;
    b.publish_batch(&c, vec![put("one", "common after", 2)])?;
    let both = b.snapshot()?;
    assert_eq!(both.mem.len(), 2);
    assert_eq!(both.term_counts(b"common")?, Counts { physical: 3, live: 2 });
    let expected = both.search(&c, &["common"], "", 10)?.results;
    assert_eq!(expected.len(), 2);
    b.publish_batch(&c, vec![put("two", "removed", 2)])?;
    assert_eq!(both.search(&c, &["common"], "", 10)?.results, expected);
    assert_eq!(frozen.term_counts(b"before")?.live, 1);
    assert_eq!(both.term_counts(b"before")?.live, 0);
    b.flush()?;
    assert_eq!(
        LiveCut::load(&root.join(REL))?.term_counts(b"common")?,
        Counts { physical: 3, live: 1 }
    );
    drop(b);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn delta_packed_boundary_and_pinned_reader() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("packed-stack");
    let c = Context::background();
    let mut b = SegmentWriter::open(&root, &c)?.into_buffered_live(&c)?;
    let mut pinned = None;
    for i in 0..70u64 {
        b.publish_batch(&c, vec![put("hot", &format!("shared version{i}"), i + 1)])?;
        let snap = b.snapshot()?;
        assert_eq!(
            snap.term_counts(b"shared")?,
            Counts {
                physical: i + 1,
                live: 1
            }
        );
        assert_eq!(snap.search(&c, &["shared"], "", 1)?.results[0].order, i + 1);
        assert!(snap.mem.len() <= if cfg!(feature = "live-arena") { 2 } else { 64 });
        if i == 31 {
            pinned = Some(snap)
        }
    }
    assert_eq!(b.buffer.flushes, if cfg!(feature = "live-arena") { 0 } else { 2 });
    b.flush()?;
    let pinned = pinned.unwrap();
    assert_eq!(pinned.mem.len(), if cfg!(feature = "live-arena") { 1 } else { 32 });
    assert_eq!(pinned.search(&c, &["shared"], "", 1)?.results[0].order, 32);
    assert_eq!(
        LiveCut::load(&root.join(REL))?.term_counts(b"shared")?,
        Counts { physical: 70, live: 1 }
    );
    drop(b);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn exact_replay_buckets_purge_and_pin() -> Result<()> {
    for mode in 0..=5 {
        exercise_replay(mode)?
    }
    Ok(())
}
#[cfg(test)]
fn exercise_replay(mode: u8) -> Result<()> {
    let open = |w: SegmentWriter, c: &Context| {
        if mode == 5 {
            w.into_hinted_live(c)
        } else if mode == 3 {
            w.into_forward_live(c)
        } else if mode == 4 {
            w.into_leveled_live(c)
        } else if mode == 0 {
            w.into_exact_live(c)
        } else {
            w.into_operand_live(c, mode == 2)
        }
    };
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("exact9");
    let c = Context::background();
    let mut b = open(SegmentWriter::open(&root, &c)?, &c)?;
    b.publish_batch(&c, vec![put("hot", "gone same same", 1)])?;
    let pin = b.snapshot()?;
    b.flush()?;
    for i in 2..=17 {
        b.publish_batch(&c, vec![put("hot", &format!("same version{i}"), i)])?;
    }
    assert_eq!(b.snapshot()?.term_counts(b"same")?.physical, 17);
    drop(b);
    let w = Arc::new(SegmentWriter::open(&root, &c)?);
    let old = w.drain_delta(&c)?;
    assert_eq!(old.term_counts(b"same")?.physical, 2);
    assert_eq!(old.search(&c, &["same", "version17"], "", 2)?.results.len(), 1);
    assert_eq!(
        w.purge_live_debt_async(Context::background(), old.clone())?
            .join()
            .unwrap()?,
        1
    );
    assert_eq!(pin.search(&c, &["gone"], "", 1)?.results.len(), 1);
    assert_eq!(old.term_counts(b"gone")?.physical, 1);
    assert_eq!(LiveCut::load(&root.join(REL))?.term_counts(b"gone")?.physical, 0);
    drop(w);
    let mut b = open(SegmentWriter::open(&root, &c)?, &c)?;
    for i in 18..=34 {
        b.publish_batch(&c, vec![put("hot", &format!("same version{i}"), i)])?;
    }
    b.flush()?;
    drop(b);
    let w = SegmentWriter::open(&root, &c)?;
    let old = w.drain_delta(&c)?;
    assert_eq!(old.term_counts(b"same")?.physical, 19);
    assert!(w.purge_live_term(&c, &old, b"same")?);
    let now = LiveCut::load(&root.join(REL))?;
    assert_eq!(now.term_counts(b"same")?, Counts { physical: 1, live: 1 });
    assert_eq!(now.search(&c, &["same"], "", 1)?.results[0].order, 34);
    assert_eq!(old.search(&c, &["same"], "", 1)?.results[0].order, 34);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn operand_cluster_merge_ties_and_losing_effects() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    for cluster in [false, true] {
        let c = Context::background();
        let dir = temp_store_dir("tied-operand");
        let mut b = SegmentWriter::open(&dir, &c)?.into_operand_live(&c, cluster)?;
        b.publish_batch(&c, (0..128).map(|i| put("key", &format!("common tag{i}"), 3)).collect())?;
        let pin = b.snapshot()?;
        b.flush()?;
        for j in 0..15 {
            b.publish_batch(
                &c,
                vec![put(
                    "key",
                    &format!("---\nsupersedes_offset: {j}\n---\nignored hot{j}"),
                    1,
                )],
            )?;
            b.flush()?;
        }
        let cut = b.snapshot()?;
        assert_eq!(pin.search(&c, &["common"], "", 200)?.results.len(), 128);
        assert_eq!(cut.search(&c, &["common"], "", 200)?.results.len(), 113);
        assert_eq!(cut.term_counts(b"ignored")?, Counts::default());
        assert!(cut.get(b"z")?.is_some());
        #[cfg(feature = "live-lz4")]
        assert_eq!(
            &fs::read(dir.join(REL).join("DELTA")).map_err(from_io)?[..8],
            if cluster { b"DLIVE008" } else { b"DLIVE009" }
        );
        b.publish_batch(&c, vec![put("key", "---\nsupersedes_offset: 17\n---\nlatest", 4)])?;
        b.flush()?;
        drop(b);
        let w = Arc::new(SegmentWriter::open(&dir, &c)?);
        let old = w.drain_delta(&c)?;
        assert_eq!(old.term_counts(b"common")?, Counts { physical: 128, live: 0 });
        assert_eq!(old.term_counts(b"latest")?.live, 1);
        for expected in [32, 32, 32, 32, 1, 0] {
            let base = w.drain_delta(&c)?;
            assert_eq!(
                w.purge_live_debt_async(Context::background(), base)?.join().unwrap()?,
                expected
            )
        }
        assert_eq!(w.drain_delta(&c)?.term_counts(b"common")?, Counts::default());
        assert_eq!(old.term_counts(b"common")?.physical, 128);
        assert_eq!(cut.search(&c, &["common"], "", 200)?.results.len(), 113);
        dostoevsky_core::goos::remove_all(&dir).map_err(from_io)?;
    }
    Ok(())
}

// Bounded handoff. The projector checks the head captured at publication,
// since the historical writer may already have committed its next batch.
pub(super) fn overlap(
    w: &SegmentWriter,
    ctx: &Context,
    b: &mut Buffer,
    batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
) -> Result<(std::time::Duration, std::time::Duration, usize)> {
    observed_overlap(w, ctx, b, batches, |_, _| {}, |_| {}, true, false, true)
}

#[allow(clippy::manual_is_multiple_of, clippy::too_many_arguments)] // carried v42.28 code, kept as delivered
fn observed_overlap(
    w: &SegmentWriter,
    ctx: &Context,
    b: &mut Buffer,
    batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
    mut observer: impl FnMut(u64, [u8; 32]) + Send,
    #[allow(unused_mut, unused_variables)] mut report: impl FnMut([u64; 6]) + Send,
    capture: bool,
    _external: bool,
    _timed: bool,
) -> Result<(std::time::Duration, std::time::Duration, usize)> {
    use std::time::{Duration, Instant};
    std::thread::scope(|scope| {
        let slots = 2;
        #[cfg(test)]
        let slots = if std::env::var_os("FOUR_SLOTS").is_some() {
            4
        } else if std::env::var_os("THREE_SLOTS").is_some() {
            3
        } else {
            slots
        };
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let slots = b.plan4210.as_ref().map_or(slots, |x| x.0);
        let (tx, rx) = std::sync::mpsc::sync_channel(slots - 1);
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let flat_mode = _external && (9..=12).contains(&MODE4212.get());
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        type Transfer = lab14::Flat;
        #[cfg(not(all(feature = "experimental-v42", feature = "codec-probe")))]
        type Transfer = ();
        let (recycle, free) = std::sync::mpsc::sync_channel::<(Vec<Record>, Vec<u8>, Transfer)>(slots);
        for _ in 0..slots {
            recycle
                .send((
                    Vec::with_capacity(1024),
                    Vec::with_capacity(2 << 20),
                    Default::default(),
                ))
                .map_err(|_| bad())?;
        }
        let mut cursor = b.view.head.count;
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let transfer_owned = MODE4212.get() >= 13;
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let retain = _external && MODE4212.get() >= 3;
        let publisher = scope.spawn(move || -> Result<_> {
            #[cfg(feature="lab-heap")] let _tag=crate::heap4213::enter(1);
            #[cfg(test)]
            let (mut slots, mut sends) = (Duration::ZERO, Duration::ZERO);
            let mut elapsed = Duration::ZERO;
            let mut peak = 0;
            #[cfg(all(test,feature="codec-probe"))]
            let mut peak_batch=(0u64,0u64,[0u64;3]);
            #[cfg(all(feature="experimental-v42",feature="codec-probe"))] let mut producer_rows=Vec::new();
            for items in batches {
                let now = Instant::now();
                let n = items.len();
                if n == 0 {
                    continue;
                }
                let bytes = items.iter().try_fold(0usize, |sum, p| {
                    sum.checked_add(128 + p.0.key.len() + p.0.id.len() + p.0.value.as_ref().map_or(0, Vec::len))
                        .ok_or_else(limit)
                })?;
                if bytes > CAP / 2 || n > 1024 {
                    return Err(limit());
                }
                let mut hints = hints::Hints::default();
                #[cfg(test)]
                let clock = Instant::now();
                #[cfg(all(feature="experimental-v42",feature="codec-probe"))]
                let wait_at=Instant::now();
                #[allow(unused_mut)] let (mut rows, payload,mut flat) = free.recv().map_err(|_| bad())?;
                #[cfg(all(feature="experimental-v42",feature="codec-probe"))]
                let waited=wait_at.elapsed().as_nanos() as u64;
                #[cfg(test)]
                {
                    slots += clock.elapsed();
                }
                #[cfg(all(feature="experimental-v42",feature="codec-probe"))] if flat_mode{std::mem::swap(&mut rows,&mut producer_rows);}
                let mut spare=Some(payload);
                if capture {
                    hints.direct=spare.take();
                    *w.hints.lock().unwrap()=Some(hints);
                }
                #[cfg(all(test,feature="codec-probe"))]
                let (at,prev)=(Instant::now(),STAGES.with(|s|*s.borrow()));
                #[cfg(all(feature="experimental-v42",feature="codec-probe"))]
                let status={
                    super::super::CLOCK_ROWS.set(_timed);
                    super::super::PARTS.set([0;5]);
                    if _external {
                        w.apply_external428(items,cursor,&mut rows,retain && !transfer_owned)
                    } else {
                        w.publish_inner(ctx, items, Some(&mut rows)).map(|_|())
                    }
                };
                #[cfg(not(all(feature="experimental-v42",feature="codec-probe")))]
                let status=w.publish_inner(ctx,items,Some(&mut rows));
                #[cfg(all(test,feature="codec-probe"))]
                {
                    let ns=at.elapsed().as_nanos() as u64;
                    if ns>peak_batch.0{
                        let stages=STAGES.with(|s|*s.borrow());
                        peak_batch=(ns,cursor,std::array::from_fn(|i|stages[i]-prev[i]));
                    }
                }
                let payload = if let Some(p)=spare {p} else {w.hints.lock().unwrap().take().and_then(|h| h.direct).ok_or_else(bad)?};
                status?;
                let (end, chain) = {
                    let g = w.view.read().unwrap();
                    (g.head.count, g.head.chain)
                };
                if rows.len() != n
                    || cursor.checked_add(n as u64) != Some(end)
                    || rows
                        .iter()
                        .enumerate()
                        .any(|(i, r)| r.offset as u64 != cursor + i as u64)
                {
                    return Err(bad());
                }
                observer(end, chain);
                cursor = end;
                peak = peak.max(payload.len());
                elapsed += now.elapsed();
                #[cfg(test)]
                let clock = Instant::now();
                #[cfg(all(feature="experimental-v42",feature="codec-probe"))]
                let send_at=Instant::now();
                #[cfg(all(feature="experimental-v42",feature="codec-probe"))] if flat_mode{flat.pack(&rows)?;std::mem::swap(&mut rows,&mut producer_rows);}
                tx.send((rows, payload, bytes, end, chain,flat)).map_err(|_| bad())?;
                #[cfg(all(feature="experimental-v42",feature="codec-probe"))]
                {
                    let sent=send_at.elapsed().as_nanos() as u64;
                    let [core,n,sync,apply]=super::super::LAB_TIMES.get();
                    report([waited,sent,core,n,sync,apply]);
                }
                #[cfg(test)]
                {
                    sends += clock.elapsed();
                }
            }
            #[cfg(test)]
            eprintln!(
                "publish_work_ms={:.3} recycle_wait_ms={:.3} handoff_send_wait_ms={:.3}",
                (elapsed - slots).as_secs_f64() * 1e3,
                slots.as_secs_f64() * 1e3,
                sends.as_secs_f64() * 1e3
            );
            #[cfg(all(test,feature="codec-probe"))]
            {
                let s=STAGES.with(|s|*s.borrow());
                let (calls,sync)=dostoevsky_core::sync::journal_probe();
                let ms=|n:u64|n as f64/1e6;
                let (rt,rm,rn)=dostoevsky_core::sync::ROUTE_NS.get();
                eprintln!("route_ms={:.3} largest_route_ms={:.3} largest_route_rows={rn}",ms(rt),ms(rm));
                eprintln!("wal_append_ms={:.3} wal_fsync_ms={:.3} syncs={} hist_apply_ms={:.3} hist_merge_wait_ms={:.3} hist_flush_wait_ms={:.3} checkpoint_ms={:.3} worst_batch_ms={:.3} worst_offset={} worst_core_ms={:.3} worst_apply_ms={:.3} worst_cp_ms={:.3}",ms(s[0].saturating_sub(sync)),ms(sync),calls,ms(s[1]),ms(s[9]),ms(s[8]),ms(s[2]),ms(peak_batch.0),peak_batch.1,ms(peak_batch.2[0]),ms(peak_batch.2[1]),ms(peak_batch.2[2]));
            }
            Ok((elapsed, peak))
        });
        let mut elapsed = Duration::ZERO;
        #[cfg(test)]
        let mut trace = Slots::default();
        #[cfg(test)]
        let mut idle = Instant::now();
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let mut available = Instant::now();
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        let mut local = Vec::new();
        #[allow(unused_mut)]
        for (mut rows, mut payload, bytes, end, chain, mut flat) in rx {
            #[cfg(test)]
            let before = trace.begin(idle, payload.as_ptr() as usize);
            let now = Instant::now();
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            if flat_mode {
                flat.unpack(&mut local)?;
                std::mem::swap(&mut rows, &mut local);
            }
            let start = b.view.head.count;
            if start.checked_add(rows.len() as u64) != Some(end)
                || rows
                    .iter()
                    .enumerate()
                    .any(|(i, r)| r.offset as u64 != start + i as u64)
            {
                return Err(bad());
            }
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            {
                TIMES4211.set([0; 5]);
                SUB4212.set([0; 6]);
            }
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            let (before_flush, early) = (
                b.flushes,
                b.plan4210
                    .as_ref()
                    .is_some_and(|x| x.1 > 0 && start > 0 && start % x.1 as u64 == 0),
            );
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            if early {
                b.freeze(w)?;
            }
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            let rotated = Instant::now();
            if b.replay + bytes > CAP / 2 {
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                {
                    b.trace[0] += 1;
                }
                b.freeze(w)?
            }
            b.apply_at(w, &rows, &payload, bytes, Some(chain))?;
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            let recycle4211 = Instant::now();
            // Return owned record buffers to the publisher intact.
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            if !retain {
                rows.clear();
            }
            #[cfg(not(all(feature = "experimental-v42", feature = "codec-probe")))]
            rows.clear();
            payload.clear();
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            if flat_mode {
                std::mem::swap(&mut rows, &mut local);
                flat.clear();
            }
            let _ = recycle.send((rows, payload, flat));
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            if let Some((_, _, samples)) = &mut b.plan4210 {
                let done = Instant::now();
                if let Some(detail) = &mut b.detail4211 {
                    let [v, m, r, p, f] = TIMES4211.get();
                    let [a, c, d, e, g, h] = SUB4212.get();
                    detail.push([v, m, r, p, f, (done - recycle4211).as_nanos() as u64, a, c, d, e, g, h]);
                }
                samples.push([
                    end,
                    (now - available).as_nanos() as u64,
                    (done - now).as_nanos() as u64,
                    (b.flushes - before_flush) as u64,
                    if early { (rotated - now).as_nanos() as u64 } else { 0 },
                ]);
                available = done;
            }
            elapsed += now.elapsed();
            #[cfg(test)]
            {
                trace.end(before, now.elapsed());
                idle = Instant::now();
            }
        }
        #[cfg(test)]
        trace.emit();
        let (published, peak) = publisher.join().map_err(|_| bad())??;
        Ok((published, elapsed, peak))
    })
}

#[test]
fn background_keys_pinned_cut_and_reopen() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("worker17");
    let c = Context::background();
    let mut w = SegmentWriter::open(&root, &c)?
        .into_managed_live(&c)?
        .with_background_keys()?;
    w.publish_batch(&c, vec![put("hot", "shared first", 1)])?;
    w.flush()?;
    let pin = w.snapshot()?;
    for i in 2..=20 {
        w.publish_batch(&c, vec![put("hot", &format!("shared v{i}"), i)])?;
        w.buffer.freeze(&w.writer)?;
    }
    w.flush()?;
    assert_eq!(pin.search(&c, &["shared"], "", 1)?.results[0].order, 1);
    drop(w);
    let disk = LiveCut::load(&root.join(REL))?;
    assert_eq!(disk.search(&c, &["shared"], "", 1)?.results[0].order, 20);
    assert!(disk.levels.as_ref().unwrap().stats()[0].0 < 8);
    drop(pin);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn vertical_ties_and_retractions_match_full_search() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("vertical17");
    let c = Context::background();
    let mut w = SegmentWriter::open(&root, &c)?
        .into_managed_live(&c)?
        .with_vertical_forward()?;
    let rows = (0..100)
        .map(|i| put("tie", &format!("shared text value{i}"), 1))
        .collect();
    w.publish_batch(&c, rows)?;
    w.publish_batch(
        &c,
        vec![put("aaa", "shared text before", 1), put("zzz", "shared text after", 1)],
    )?;
    let mut before = w.snapshot()?.fork();
    // Compare against the original full-metadata selector on unflushed rows.
    assert!(before.forward.as_ref().unwrap().vertical);
    Arc::make_mut(before.forward.as_mut().unwrap()).vertical = false;
    w.flush()?;
    let disk = LiveCut::load(&root.join(REL))?;
    for k in [1, 2, 20, 102] {
        for prefix in ["", "p/s/tie", "p/s/zzz"] {
            let expected = before.search(&c, &["shared", "text"], prefix, k)?.results;
            assert_eq!(expected, disk.search(&c, &["shared", "text"], prefix, k)?.results);
        }
    }
    assert_eq!(disk.search(&c, &["shared"], "", 200)?.results.len(), 102);
    w.publish_batch(&c, vec![put("tie", "changed", 2)])?;
    w.flush()?;
    let new = LiveCut::load(&root.join(REL))?;
    assert_eq!(new.search(&c, &["shared"], "", 200)?.results.len(), 2);
    assert_eq!(disk.search(&c, &["shared"], "", 200)?.results.len(), 102);
    assert_eq!(new.search(&c, &["changed"], "", 1)?.results[0].order, 2);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

impl BufferedLive {
    /// Explicit byte-weighted maintenance on the exclusive writer. Reads
    /// mixed-segment survivors, collects up to four files and commits once.
    /// Readers pinned to older cuts can continue independently.
    pub fn collect_forward_bytes(&mut self) -> Result<usize> {
        self.flush()?;
        self.failed = true;
        let old = self.buffer.durable.clone();
        let mut next = old.fork();
        let f = Arc::make_mut(next.forward.as_mut().ok_or_else(bad)?);
        let changed = f.collect(&self.writer.root, 4, true)?;
        if changed != 0 {
            let mut marker = Some((vec![0], vec![1]));
            next.write_run(&self.writer.root, 0, 1, || Ok(marker.take()))?;
            next.save(&self.writer.root, &old)?;
            self.buffer.durable = Arc::new(next);
            self.buffer.join(&self.writer, true)?;
        }
        self.failed = false;
        Ok(changed)
    }
}

impl BufferedLive {
    /// Enable checked frame debits on an empty managed projection.
    pub fn with_frame_accounting(mut self) -> Result<Self> {
        let mut durable = self.buffer.durable.fork();
        if self.buffer.view.head.count != 0 || !durable.forward.as_ref().is_some_and(|f| f.managed && !f.vertical) {
            return Err(bad());
        }
        Arc::make_mut(durable.forward.as_mut().unwrap()).accounted = true;
        self.buffer.view.forward = durable.forward.clone();
        self.buffer.durable = Arc::new(durable);
        Ok(self)
    }
    /// DLIVE016. Choose before publishing any records on a fresh managed store.
    pub fn with_semantic_edits(self) -> Result<Self> {
        let mut s = self.with_frame_accounting()?;
        if s.buffer.durable.serial != 0 {
            return Err(bad());
        }
        let mut cut = s.buffer.durable.fork();
        cut.semantic = Some(Arc::default());
        s.buffer.view.semantic = cut.semantic.clone();
        s.buffer.durable = Arc::new(cut);
        Ok(s)
    }
    /// Schedule a physical rewrite of the durable prefix. Newer counter
    /// operands remain ordered after it. The next flush joins the job.
    pub fn schedule_posting_settlement(&mut self) -> Result<bool> {
        self.schedule_prefix(false)
    }
    fn schedule_prefix(&mut self, elide: bool) -> Result<bool> {
        if self.failed {
            return Err(bad());
        }
        let base = &self.buffer.durable;
        if !base.forward.as_ref().is_some_and(|f| f.accounted) {
            return Err(bad());
        }
        let mut pending = self.writer.delta_job.lock().unwrap();
        if pending.is_some() || base.runs.is_empty() || self.buffer.job.is_some() {
            return Ok(false);
        }
        let root = self.writer.root.clone();
        let mut scratch = base.fork();
        scratch.serial = u64::MAX - 1;
        *pending = Some(
            std::thread::Builder::new()
                .name("live-posting-settle".into())
                .spawn(move || {
                    let inputs = scratch.runs.clone();
                    scratch.settle_filtered(&root, elide)?;
                    Ok((inputs, scratch.runs.pop().ok_or_else(bad)?))
                })
                .map_err(from_io)?,
        );
        Ok(true)
    }
    /// Verify the active generation against both debt limits. The audit
    /// streams every term and is charged to the caller.
    pub fn flush_checked_debt(&mut self) -> Result<()> {
        self.flush_policy(false)
    }
    /// Opt-in alternative, allowing 32 dead postings for small terms.
    pub fn flush_slack_debt(&mut self) -> Result<()> {
        self.flush_policy(true)?;
        if let Some(chain) = &self.buffer.durable.semantic {
            self.failed = true;
            chain.lock().map_err(|_| bad())?.wait()?;
            self.failed = false;
        }
        Ok(())
    }
    fn flush_policy(&mut self, slack: bool) -> Result<()> {
        self.flush()?;
        let f = self
            .buffer
            .durable
            .forward
            .as_ref()
            .filter(|f| f.accounted)
            .ok_or_else(bad)?;
        let (p, l) = f.totals();
        let mut selected = BTreeMap::new();
        let base = self.buffer.durable.clone();
        if u128::from(p) * 5 > u128::from(l) * 8
            || if slack {
                !store::slack_plan(&base, &mut selected)?
            } else {
                store::scan_debt(&base, &mut selected)?.2 > 64
            }
        {
            return self.flush_maintained();
        }
        if !selected.is_empty() {
            self.failed = true;
            let expected = selected.len();
            *self.writer.delta.lock().unwrap() = Some(base.clone());
            let count = self
                .writer
                .purge_ids(&Context::background(), &base, selected, base.debt.clone(), None)?;
            if count != expected {
                return Err(bad());
            }
            self.buffer.durable = self.writer.delta.lock().unwrap().take().ok_or_else(bad)?;
            self.buffer.join(&self.writer, true)?;
            self.failed = false;
        }
        Ok(())
    }
    /// Explicit barrier. Include this cost in a fully settled ingestion rate.
    pub fn flush_maintained(&mut self) -> Result<()> {
        self.flush()?;
        if !self.buffer.view.forward.as_ref().is_some_and(|f| f.accounted) {
            return Err(bad());
        }
        self.failed = true;
        let old = self.buffer.durable.clone();
        let mut next = old.fork();
        let f = Arc::make_mut(next.forward.as_mut().ok_or_else(bad)?);
        loop {
            let (p, l) = f.totals();
            if u128::from(p) * 5 <= u128::from(l) * 8 {
                break;
            }
            if f.collect(&self.writer.root, 4, true)? == 0 {
                return Err(bad());
            }
        }
        next.settle_stream(&self.writer.root)?;
        next.save(&self.writer.root, &old)?;
        self.buffer.durable = Arc::new(next);
        self.buffer.join(&self.writer, true)?;
        self.buffer.view.candidates = self.buffer.durable.candidates.clone();
        self.failed = false;
        Ok(())
    }
}

#[test]
fn accounted_gc_and_posting_barrier_preserve_pins() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("settle18");
    let ctx = Context::background();
    let mut w = SegmentWriter::open(&root, &ctx)?
        .into_managed_live(&ctx)?
        .with_background_keys()?
        .with_frame_accounting()?;
    w.publish_batch(&ctx, (0..30).map(|i| put(&format!("k{i}"), "common old", 1)).collect())?;
    w.flush()?;
    let pin = w.snapshot()?;
    for i in 2..=4 {
        w.publish_batch(
            &ctx,
            (0..11)
                .map(|j| put(&format!("k{j}"), &format!("common new v{i}"), i))
                .collect(),
        )?;
        w.flush()?;
    }
    let before = w.snapshot()?;
    let f = before.forward.as_ref().unwrap();
    let bytes: u64 = (0..63)
        .filter_map(|i| f.get(i).unwrap())
        .map(|v| v.len() as u64 + 16)
        .sum();
    assert_eq!(f.totals().1, bytes);
    assert!(before.term_counts(b"common")?.needs_purge());
    w.flush_maintained()?;
    let reopened = LiveCut::load(&root.join(REL))?;
    assert_eq!(reopened.forward.as_ref().unwrap().totals().1, bytes);
    assert_eq!(reopened.term_counts(b"common")?, Counts { physical: 30, live: 30 });
    assert_eq!(
        reopened.search(&ctx, &["common"], "", 100)?.results,
        before.search(&ctx, &["common"], "", 100)?.results
    );
    assert_eq!(pin.search(&ctx, &["old"], "", 100)?.results.len(), 30);
    w.publish_batch(&ctx, vec![put("k1", "common changed", 5)])?;
    w.flush_maintained()?;
    assert_eq!(w.snapshot()?.term_counts(b"new")?.live, 10);
    drop(w);
    drop(pin);
    drop(before);
    drop(reopened);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct Slots {
    samples: Vec<[u64; 7]>,
    detail: Vec<[u64; 8]>,
    addresses: Vec<usize>,
}
#[cfg(test)]
impl Slots {
    pub(super) fn begin(&mut self, idle: Instant, addr: usize) -> ([u64; 10], [u64; 10], [u64; 8]) {
        let wait = idle.elapsed().as_nanos() as u64;
        let i = self.addresses.iter().position(|a| *a == addr).unwrap_or_else(|| {
            self.addresses.push(addr);
            self.addresses.len() - 1
        });
        self.samples.push([i as u64, wait, 0, 0, 0, 0, 0]);
        (
            STAGES.with(|v| *v.borrow()),
            pipeline::COST.with(|v| v.get()),
            pipeline::DETAIL.with(|v| v.get()),
        )
    }
    pub(super) fn end(&mut self, (s, c, d): ([u64; 10], [u64; 10], [u64; 8]), hold: std::time::Duration) {
        let a = self.samples.last_mut().unwrap();
        let z = STAGES.with(|v| *v.borrow());
        let t = pipeline::COST.with(|v| v.get());
        a[2] = hold.as_nanos() as u64;
        a[3] = z[4] - s[4];
        a[4] = z[5] - s[5];
        a[5] = t[1] - c[1];
        a[6] = t[3] - c[3];
        let v = pipeline::DETAIL.with(|x| x.get());
        self.detail.push(std::array::from_fn(|i| v[i] - d[i]));
    }
    pub(super) fn emit(&self) {
        if std::env::var_os("WAVES18").is_none() {
            return;
        }
        let sum = |i: usize| self.samples.iter().map(|a| a[i]).sum::<u64>() as f64 / 1e6;
        eprintln!("project_starve_wait_ms={:.3} slot_hold_ms={:.3} fold_state_ms={:.3} fold_membership_ms={:.3} fold_pack_ms={:.3} rotate_wait_ms={:.3}",sum(1),sum(2),sum(3),sum(4),sum(5),sum(6));
        let mut lines = String::with_capacity(18000);
        for a in &self.samples {
            use std::fmt::Write;
            writeln!(
                lines,
                "slot20 {} {} {} {} {} {} {}",
                a[0], a[1], a[2], a[3], a[4], a[5], a[6]
            )
            .unwrap();
        }
        for v in &self.detail {
            use std::fmt::Write;
            writeln!(
                lines,
                "detail21 {} {} {} {} {} {} {} {}",
                v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7]
            )
            .unwrap();
        }
        eprint!("{lines}");
    }
}
// Benchmark-only. One exclusive writer and fresh contiguous records.
// The last consumer to release a committed batch returns its credit.
#[cfg(test)]
pub(super) mod fan {
    use super::*;
    use std::sync::mpsc::{sync_channel, SyncSender};
    use std::time::Duration;
    struct Batch {
        slot: usize,
        rows: Vec<Record>,
        bytes: usize,
        credits: SyncSender<usize>,
    }
    impl Drop for Batch {
        fn drop(&mut self) {
            let _ = self.credits.try_send(self.slot);
        }
    }
    pub(in super::super) fn run(
        w: &SegmentWriter,
        ctx: &Context,
        b: &mut Buffer,
        batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
    ) -> Result<(Duration, Duration, usize)> {
        let start = b.view.head.count;
        let target = &mut *b;
        {
            let v = w.view.read().unwrap();
            v.check(&w.node)?;
            if v.head.count != start || v.head.chain != target.view.head.chain {
                return Err(bad());
            }
        }
        let ((published, count), projected) = std::thread::scope(|scope| -> Result<_> {
            let (ht, hr) = sync_channel::<(Arc<Batch>, bool)>(1);
            let (pt, pr) = sync_channel::<Arc<Batch>>(1);
            let (ack, done) = sync_channel(1);
            let (credits, slots) = sync_channel(2);
            for i in 0..2 {
                credits.send(i).map_err(|_| bad())?;
            }
            let history = scope.spawn(move || -> Result<()> {
                let mut job = w.worker.lock().unwrap();
                for (a, checkpoint) in hr {
                    if job.flush.as_ref().is_none_or(|j| j.is_finished()) {
                        w.join(&mut job)?
                    } else {
                        w.compact(&mut job, false)?
                    }
                    let delay = pace(w.view.read().unwrap().runs.iter().filter(|r| r.level == 0).count());
                    if delay > 0 {
                        std::thread::sleep(Duration::from_micros(delay));
                    }
                    stage!(1, w.apply(&a.rows, &mut job, true)?);
                    if checkpoint {
                        stage!(2, w.finish_checkpoint(&mut job)?);
                        ack.send(()).map_err(|_| bad())?;
                    }
                }
                let s = STAGES.with(|x| *x.borrow());
                eprintln!(
                    "hist_apply_ms={:.3} hist_merge_wait_ms={:.3} hist_flush_wait_ms={:.3} checkpoint_ms={:.3}",
                    s[1] as f64 / 1e6,
                    s[9] as f64 / 1e6,
                    s[8] as f64 / 1e6,
                    s[2] as f64 / 1e6
                );
                Ok(())
            });
            let projector = scope.spawn(move || -> Result<Duration> {
                let b = target;
                let mut trace = Slots::default();
                let mut idle = Instant::now();
                let mut elapsed = Duration::ZERO;
                for a in pr {
                    let before = trace.begin(idle, a.slot);
                    let begin = Instant::now();
                    if b.replay + a.bytes > CAP / 2 {
                        b.freeze(w)?;
                    }
                    b.apply_at(w, &a.rows, &[], a.bytes, None)?;
                    drop(a);
                    elapsed += begin.elapsed();
                    trace.end(before, begin.elapsed());
                    idle = Instant::now();
                }
                trace.emit();
                Ok(elapsed)
            });
            let publisher = scope.spawn(move || -> Result<_> {
                let mut cursor = start;
                let mut wait = Duration::ZERO;
                let mut sends = Duration::ZERO;
                let mut work = Duration::ZERO;
                let mut worst = (Duration::ZERO, 0);
                for items in batches {
                    if items.is_empty() {
                        continue;
                    }
                    let t = Instant::now();
                    let slot = slots.recv().map_err(|_| bad())?;
                    wait += t.elapsed();
                    let t = Instant::now();
                    let bytes = items.iter().try_fold(0usize, |sum, p| {
                        sum.checked_add(
                            128 + p.0.key.len() + p.0.id.len() + p.0.value.as_ref().map_or(0, Vec::len),
                        )
                        .ok_or_else(limit)
                    })?;
                    if items.len() > 1024
                        || bytes > CAP / 2
                        || items
                            .iter()
                            .map(|p| p.0.value.as_ref().map_or(0, Vec::len))
                            .sum::<usize>()
                            > (4 << 20)
                    {
                        return Err(limit());
                    }
                    for p in &items {
                        admission(p.0.value.as_deref().ok_or_else(bad)?)?;
                    }
                    let batch: Vec<_> = items
                        .into_iter()
                        .map(|p| Publication {
                            topic: TOPIC.into(),
                            message: p.0,
                        })
                        .collect();
                    let rows = stage!(0, w.node.publish_batch(ctx, &batch)?);
                    if rows.len() != batch.len()
                        || rows
                            .iter()
                            .enumerate()
                            .any(|(i, r)| r.offset as u64 != cursor + i as u64)
                    {
                        return Err(bad());
                    }
                    let end = cursor + rows.len() as u64;
                    if let Ok(window) =
                        w.node
                            .pin_window(ctx, &Partition::new(TOPIC, 0), cursor as i64, end as i64)
                    {
                        let mut recent = w.recent.write().unwrap();
                        recent.insert(0, Arc::new(window));
                        recent.truncate(2);
                    }
                    let delta = w.node.segmented_bytes()?.saturating_sub(
                        w.stats
                            .last_checkpoint
                            .load(std::sync::atomic::Ordering::Relaxed),
                    );
                    let cp = checkpoint_due(delta, w.clock.lock().unwrap().elapsed());
                    let a = Arc::new(Batch {
                        slot,
                        rows,
                        bytes,
                        credits: credits.clone(),
                    });
                    work += t.elapsed();
                    let send = Instant::now();
                    pt.send(a.clone()).map_err(|_| bad())?;
                    ht.send((a, cp)).map_err(|_| bad())?;
                    sends += send.elapsed();
                    let fence = Instant::now();
                    if cp {
                        done.recv().map_err(|_| bad())?;
                        work += fence.elapsed();
                    }
                    worst = worst.max((t.elapsed(), cursor));
                    cursor = end;
                }
                eprintln!("publish_work_ms={:.3} recycle_wait_ms={:.3} handoff_send_wait_ms={:.3} worst_batch_ms={:.3} worst_offset={}",work.as_secs_f64()*1e3,wait.as_secs_f64()*1e3,sends.as_secs_f64()*1e3,worst.0.as_secs_f64()*1e3,worst.1);
                #[cfg(feature = "codec-probe")]
                {
                    let (calls, sync) = dostoevsky_core::sync::journal_probe();
                    let (rt, rm, rn) = dostoevsky_core::sync::ROUTE_NS.get();
                    let ms = |x: u64| x as f64 / 1e6;
                    let core = STAGES.with(|x| x.borrow()[0]);
                    eprintln!("wal_append_ms={:.3} wal_fsync_ms={:.3} syncs={calls} route_ms={:.3} largest_route_ms={:.3} largest_route_rows={rn}",ms(core.saturating_sub(sync)),ms(sync),ms(rt),ms(rm));
                }
                Ok((work + wait, cursor))
            });
            let result = publisher.join().map_err(|_| bad())??;
            history.join().map_err(|_| bad())??;
            Ok((result, projector.join().map_err(|_| bad())??))
        })?;
        let v = w.view.read().unwrap();
        if count != v.head.count || b.view.head.token() != v.head.token() {
            return Err(bad());
        }
        Ok((published, projected, 0))
    }
}

#[test]
fn fanout_reopens_both_indexes_and_rejects_duplicate() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("fanout20");
    let ctx = Context::background();
    let mut w = SegmentWriter::open(&root, &ctx)?
        .into_managed_live(&ctx)?
        .with_semantic_edits()?;
    fan::run(
        &w.writer,
        &ctx,
        &mut w.buffer,
        (1..=20).map(|n| vec![put("a", &format!("token{n}"), n)]),
    )?;
    w.flush_slack_debt()?;
    assert_eq!(w.snapshot()?.search(&ctx, &["token20"], "", 1)?.results.len(), 1);
    assert!(fan::run(
        &w.writer,
        &ctx,
        &mut w.buffer,
        std::iter::once(vec![put("a", "token20", 20)])
    )
    .is_err());
    drop(w);
    let reopened = SegmentWriter::open(&root, &ctx)?;
    assert_eq!(reopened.search(&ctx, &["token20"], "", 1)?.results.len(), 1);
    assert_eq!(
        LiveCut::load(&root.join(REL))?.head.token(),
        reopened.view.read().unwrap().head.token()
    );
    drop(reopened);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
impl BufferedLive {
    pub(in super::super) fn enable_coalescing(&mut self) {
        self.buffer.coalesce = true;
    }
    // While a frozen prefix is in flight, charge it until the owner joins.
    pub(in super::super) fn budget(&self) -> (u64, usize) {
        (
            self.buffer.durable.head.count,
            self.buffer.replay + self.buffer.pending_charge.unwrap_or(0),
        )
    }
    pub(in super::super) fn can_defer(&self) -> bool {
        let (l, charge) = self.budget();
        l > 0
            && self.buffer.view.head.count - l < 256
            && charge < 524288
            && (self.buffer.job.is_none() || self.buffer.pending_charge.is_some())
    }
    pub(in super::super) fn poll_owner(&mut self) -> Result<()> {
        if self.failed {
            return Err(bad());
        }
        if self.buffer.pending_charge.is_some() && self.buffer.job.as_ref().is_some_and(|j| j.is_finished()) {
            self.failed = true;
            self.buffer.join(&self.writer, false)?;
            self.failed = false;
        }
        Ok(())
    }
    pub(in super::super) fn start_owner(&mut self) -> Result<()> {
        if self.buffer.job.is_some() || self.buffer.charge == 0 {
            return Ok(());
        }
        self.failed = true;
        let charge = self.buffer.replay;
        self.buffer.freeze(&self.writer)?;
        self.buffer.pending_charge = Some(charge);
        self.writer.freeze(&mut self.writer.worker.lock().unwrap())?;
        self.failed = false;
        Ok(())
    }
}

#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
impl SegmentWriter {
    // Only for an isolated fresh fixture. The caller has already synced the encrypted group.
    fn apply_external428(
        &self,
        items: Vec<PreparedPut>,
        start: u64,
        rows: &mut Vec<Record>,
        retain: bool,
    ) -> Result<()> {
        let mut job = self.worker.lock().unwrap();
        if job.flush.as_ref().is_none_or(|j| j.is_finished()) {
            self.join(&mut job)?
        } else {
            self.compact(&mut job, false)?
        }
        if self.view.read().unwrap().head.count != start {
            return Err(bad());
        }
        let links: Vec<_> = items.iter().map(|item| item.1).collect();
        if !retain {
            rows.clear();
        }
        rows.truncate(items.len());
        for (i, item) in items.into_iter().enumerate() {
            let m = item.0;
            let value = m.value.ok_or_else(bad)?;
            admission(&value)?;
            let offset = i64::try_from(start + i as u64).map_err(|_| limit())?;
            if let Some(row) = rows.get_mut(i) {
                row.offset = offset;
                row.key.clone_from(&m.key);
                row.id.clone_from(&m.id);
                row.value.replace_bytes(&value);
                continue;
            }
            let mut row = Record {
                topic: TOPIC.into(),
                key: m.key,
                id: m.id,
                offset,
                ..Default::default()
            };
            row.value.set(value);
            rows.push(row);
        }
        super::super::DETAIL.set([0; 3]);
        let tick = std::time::Instant::now();
        self.apply_bound429(rows, &mut job, true, &links)?;
        super::super::LAB_TIMES.set([0, 0, 0, tick.elapsed().as_nanos() as u64]);
        Ok(())
    }
}
#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
impl BufferedLive {
    /// Disposable research projections. Consume the writer so it cannot accept native appends afterwards.
    pub fn measure428(
        self,
        ctx: &Context,
        batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
        observer: impl FnMut(u64, [u8; 32]) + Send,
        report: impl FnMut([u64; 14]) + Send,
        external: bool,
        timed: bool,
    ) -> Result<([std::time::Instant; 3], [u64; 9])> {
        self.measure429(ctx, batches, observer, report, external, timed, false)
            .map(|(t, v, _)| (t, v))
    }
    #[allow(clippy::too_many_arguments)] // carried v42.28 code, kept as delivered
    pub fn measure429(
        self,
        ctx: &Context,
        batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
        observer: impl FnMut(u64, [u8; 32]) + Send,
        report: impl FnMut([u64; 14]) + Send,
        external: bool,
        timed: bool,
        defer: bool,
    ) -> Result<([std::time::Instant; 3], [u64; 9], [u64; 7])> {
        self.measure4210(ctx, batches, observer, report, external, timed, defer, None)
            .map(|(a, b, c, _)| (a, b, c))
    }
    #[allow(clippy::too_many_arguments, clippy::type_complexity)] // carried v42.28 code, kept as delivered
    pub fn measure4210(
        mut self,
        ctx: &Context,
        batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
        observer: impl FnMut(u64, [u8; 32]) + Send,
        mut report: impl FnMut([u64; 14]) + Send,
        external: bool,
        timed: bool,
        defer: bool,
        plan: Option<(usize, usize)>,
    ) -> Result<([std::time::Instant; 3], [u64; 9], [u64; 7], Vec<[u64; 5]>)> {
        if let Some((slots, rotate)) = plan {
            if !external || !matches!(slots, 2 | 4) || !matches!(rotate, 0 | 12288) {
                return Err(bad());
            }
            self.buffer.plan4210 = Some((slots, rotate, Vec::with_capacity(528)));
        }
        self.buffer.defer429 = defer;
        super::store::SERVICE429.set([0; 4]);
        if self.failed || self.buffer.view.head.count != 0 || self.writer.view.read().unwrap().head.count != 0 {
            return Err(bad());
        }
        observed_overlap(
            &self.writer,
            ctx,
            &mut self.buffer,
            batches,
            observer,
            |x| {
                let [a, b, c, d, e, f] = x;
                let [g, h, i] = super::super::DETAIL.get();
                let [j, k, l, m, n] = super::super::PARTS.get();
                report([a, b, c, d, e, f, g, h, i, j, k, l, m, n])
            },
            true,
            external,
            timed,
        )?;
        let joined = std::time::Instant::now();
        let mut trace = self.buffer.trace;
        trace[6] = self.buffer.view.head.count - trace[3];
        trace[7] = self.buffer.charge as u64;
        trace[8] = self.buffer.replay as u64;
        self.buffer.settle = [0; 3];
        self.buffer.drain(&self.writer)?;
        let drained = std::time::Instant::now();
        trace[4] = self.buffer.trace[4] - trace[4];
        trace[5] = self.buffer.trace[5];
        if std::env::var_os("DOST_428_SETTLE").is_some() {
            let [wait, install, service] = self.buffer.settle;
            eprintln!("settle428 {wait} {install} {service}");
        }
        if external {
            let mut job = self.writer.worker.lock().unwrap();
            self.writer.freeze(&mut job)?;
            self.writer.join(&mut job)?;
            self.writer.compact(&mut job, true)?;
            if self.writer.node.retained_range(&Partition::new(TOPIC, 0))?.end != 0 {
                return Err(bad());
            }
        } else {
            self.writer.flush()?;
        }
        let ready = std::time::Instant::now();
        let before = self.buffer.durable.runs.len();
        let tail = if defer {
            self.buffer.defer429 = false;
            self.buffer.join(&self.writer, true)?;
            ready.elapsed().as_nanos() as u64
        } else {
            0
        };
        let [wait, install, save, jobs] = super::store::SERVICE429.get();
        Ok((
            [joined, drained, ready],
            trace,
            [
                before as u64,
                self.buffer.durable.runs.len() as u64,
                tail,
                wait,
                install,
                save,
                jobs,
            ],
            self.buffer.plan4210.take().map(|x| x.2).unwrap_or_default(),
        ))
    }
    /// Reopen both disposable projections only at the cryptographically checked source cut.
    pub fn check428(dir: &Path, ctx: &Context, cut: &str, keys: &[(String, String, i64, String)]) -> Result<()> {
        let root = dir.join(REL);
        let history = disk::load(&root)?;
        let live = LiveCut::load(&root)?;
        if history.head.token() != cut || live.head.token() != cut {
            return Err(bad());
        }
        for (term, prefix, offset, digest) in keys {
            let a = history.search(ctx, &[term], prefix, 1)?;
            let b = live.search(ctx, &[term], prefix, 1)?;
            if a.results.len() != 1
                || a.results != b.results
                || a.results[0].offset != *offset
                || a.results[0].sha256 != *digest
            {
                return Err(bad());
            }
        }
        Ok(())
    }
}

#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
/// Disposable external projections only. Never return the writer to native callers.
pub struct WaveLab(BufferedLive);
#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
impl WaveLab {
    pub(crate) fn read27(path: &Path) -> Result<Arc<LiveCut>> {
        let live = LiveCut::load(&path.join(REL))?;
        if live.semantic.is_none() || live.head.count == 0 {
            return Err(bad());
        }
        Ok(Arc::new(live))
    }
    pub(crate) fn restored26(path: &Path, c: &Context) -> Result<Self> {
        let w = SegmentWriter::open_inner(path, c, false)?;
        let live = w.into_managed_live(c)?;
        if live.buffer.durable.semantic.is_none() || live.buffer.durable.head.count == 0 {
            return Err(bad());
        }
        Ok(Self(live.with_background_keys()?))
    }
    pub fn new(path: &Path, c: &Context) -> Result<Self> {
        Ok(Self(
            SegmentWriter::open(path, c)?
                .into_managed_live(c)?
                .with_semantic_edits()?
                .with_background_keys()?,
        ))
    }
    pub(crate) fn snapshot19(&self) -> Result<Arc<LiveCut>> {
        self.0.snapshot()
    }
    pub(crate) fn settle_sdk19(&mut self, seed: &mut u64) -> Result<()> {
        let _pin = self.census_pin18()?;
        fn census(path: &Path) -> Result<u64> {
            let mut n = 0u64;
            for e in dostoevsky_core::goos::read_dir(path).map_err(|e| from_io(std::io::Error::from(e)))? {
                let entry_path = path.join(&e.name);
                if fs::symlink_metadata(&entry_path).map_err(from_io)?.file_type().is_dir() {
                    n += census(&entry_path)?;
                    continue;
                }
                let x = e.name.to_string_lossy();
                if !(x.ends_with(".run") || x == "MANIFEST" || x.starts_with("live-") && x.ends_with(".bin")) {
                    n = n
                        .checked_add(fs::symlink_metadata(&entry_path).map_err(from_io)?.len())
                        .ok_or_else(limit)?;
                }
            }
            Ok(n)
        }
        let bytes = census(&self.0.writer.root)?;
        if *seed == 0 {
            *seed = bytes;
        }
        if *seed > 0 && 2 * u128::from(bytes) > 3 * u128::from(*seed) {
            self.background15(true)?;
        }
        Ok(())
    }
    pub fn configure4213(&mut self, variant: &str) -> Result<()> {
        let mode = match variant {
            "arena" => 2,
            "reuse" => 3,
            "trim" => 4,
            "fused" => 5,
            "raw" => 6,
            "remove" => 7,
            "hash" => 8,
            "flat" => 9,
            "scratch" => 10,
            "purge" => 11,
            "long" => 12,
            "base15" | "decay15" | "one" => 13,
            "two" => 14,
            "four" => 15,
            "d250" | "d500" | "d1000" | "serial16" => 16,
            "pool2" => 17,
            "pool4" => 18,
            "cap15" | "cap20" | "fast17" => 19,
            "read2" => 20,
            _ => return Err(bad()),
        };
        MODE4212.set(mode);
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            self.0.buffer.trim = (4..=9).contains(&mode);
        }
        Ok(())
    }
    pub fn background15(&mut self, last: bool) -> Result<()> {
        let w = &mut self.0;
        if !w.buffer.view.mem.is_empty() || !w.schedule_prefix(true)? {
            return Err(bad());
        }
        if last {
            w.failed = true;
            w.buffer.join(&w.writer, true)?;
            w.failed = false;
        }
        Ok(())
    }
    /// Pin the visible and durable cuts across the lab census. Transient
    /// staging names are only inspected while no prefix job is scheduled.
    pub fn census_pin18(&self) -> Result<(Arc<LiveCut>, Arc<LiveCut>)> {
        let w = &self.0;
        if w.failed
            || w.buffer.job.is_some()
            || w.buffer.key_job.is_some()
            || w.writer.delta_job.lock().unwrap().is_some()
            || !w.buffer.view.mem.is_empty()
        {
            return Err(bad());
        }
        Ok((w.buffer.durable.clone(), w.snapshot()?))
    }
    pub fn fused16(&self) -> u64 {
        FUSED16.replace(0)
    }
    pub fn run_count14(&self) -> usize {
        self.0.buffer.durable.runs.len()
    }
    pub fn quantities(&self) -> [u64; 2] {
        self.0.buffer.durable.quantities()
    }
    // Entire settled prefix only. No key-level watermark or history can be removed here.
    pub fn sweep14(&mut self) -> Result<()> {
        let w = &mut self.0;
        if w.failed
            || w.buffer.job.is_some()
            || w.buffer.key_job.is_some()
            || w.writer.delta_job.lock().unwrap().is_some()
            || !w.buffer.view.mem.is_empty()
            || w.buffer.durable.head.token() != w.buffer.view.head.token()
        {
            return Err(bad());
        }
        w.failed = true;
        let old = w.buffer.durable.clone();
        let mut next = old.fork();
        next.settle_filtered(&w.writer.root, true)?;
        next.recount_filter()?;
        next.save(&w.writer.root, &old)?;
        w.buffer.durable = Arc::new(next);
        w.buffer.join(&w.writer, true)?;
        w.buffer.view.candidates = w.buffer.durable.candidates.clone();
        w.failed = false;
        Ok(())
    }
    pub fn charges4213(&self) -> [usize; 4] {
        let v = self.0.writer.view.read().unwrap();
        [
            v.charge,
            v.runs.len(),
            self.0.buffer.charge,
            self.0.buffer.pending_charge.unwrap_or(0),
        ]
    }
    pub fn profile4212(arena: bool) {
        MODE4212.set(if arena { 2 } else { 1 });
    }
    #[allow(clippy::too_many_arguments, clippy::type_complexity)] // carried v42.28 code, kept as delivered
    pub fn wave(
        &mut self,
        ctx: &Context,
        batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
        observer: impl FnMut(u64, [u8; 32]) + Send,
        report: impl FnMut([u64; 6]) + Send,
        slots: usize,
        rotation: usize,
        drain: bool,
    ) -> Result<([u64; 11], Vec<[u64; 5]>, Vec<[u64; 12]>)> {
        let w = &mut self.0;
        let b = &mut w.buffer;
        if w.failed
            || !matches!(slots, 2 | 4)
            || !matches!(rotation, 0 | 12288)
            || b.view.head.token() != w.writer.view.read().unwrap().head.token()
        {
            return Err(bad());
        }
        w.failed = true;
        let initial = b.durable.runs.len();
        b.plan4210 = Some((slots, rotation, Vec::with_capacity(264)));
        b.detail4211 = Some(Vec::with_capacity(264));
        super::store::SERVICE429.set([0; 4]);
        #[cfg(feature = "lab-heap")]
        let _tag = crate::heap4213::enter(2);
        observed_overlap(&w.writer, ctx, b, batches, observer, report, true, true, false)?;
        if b.view.head.token() != w.writer.view.read().unwrap().head.token() {
            return Err(bad());
        }
        let at = std::time::Instant::now();
        if drain {
            b.drain(&w.writer)?;
        }
        let settle = if drain { at.elapsed().as_nanos() as u64 } else { 0 };
        let at = std::time::Instant::now();
        if drain {
            let mut job = w.writer.worker.lock().unwrap();
            w.writer.freeze(&mut job)?;
            w.writer.join(&mut job)?;
            w.writer.compact(&mut job, true)?;
            if w.writer.node.retained_range(&Partition::new(TOPIC, 0))?.end != 0 {
                return Err(bad());
            }
        }
        let history = if drain { at.elapsed().as_nanos() as u64 } else { 0 };
        let [wait, install, save, jobs] = super::store::SERVICE429.get();
        let info = [
            initial as u64,
            b.durable.runs.len() as u64,
            jobs,
            wait,
            install,
            save,
            settle,
            history,
            b.durable.head.count,
            b.view.head.count,
            u64::from(w.writer.delta_job.lock().unwrap().is_some()),
        ];
        w.failed = false;
        Ok((
            info,
            b.plan4210.take().ok_or_else(bad)?.2,
            b.detail4211.take().ok_or_else(bad)?,
        ))
    }
    pub fn check(path: &Path, ctx: &Context, cut: &str, old: &[(String, String)]) -> Result<()> {
        let root = path.join(REL);
        let live = LiveCut::load(&root)?;
        let hist = disk::load(&root)?;
        if live.head.token() != cut || hist.head.token() != cut {
            return Err(bad());
        }
        for (term, prefix) in old {
            if !live.search(ctx, &[term], prefix, 1)?.results.is_empty()
                || !hist.search(ctx, &[term], prefix, 1)?.results.is_empty()
            {
                return Err(invalid("retired term visible at latest cut"));
            }
            let expected = term.parse::<i64>().map_err(|_| bad())?;
            let mut hits = 0;
            for run in &hist.runs {
                run.visit_term(term.as_bytes(), |id| {
                    let h = run.doc(id)?.0;
                    if h.offset == expected && matches_prefix(&h.key, prefix) {
                        hits += 1
                    }
                    Ok(true)
                })?;
            }
            if hits != 1 {
                return Err(invalid("missing or duplicate historical posting"));
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "experimental-v42", feature = "codec-probe"))]
#[test]
fn settled_elision_preserves_old_cut_and_term_reuse() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("sweep4214");
    let c = Context::background();
    let mut lab = WaveLab::new(&root, &c)?;
    lab.configure4213("purge")?;
    lab.0.publish_batch(&c, vec![put("hot", "oldterm", 1)])?;
    lab.0.flush()?;
    let pin = lab.0.snapshot()?;
    lab.0.publish_batch(&c, vec![put("hot", "newterm", 3)])?;
    lab.0.flush()?;
    lab.sweep14()?;
    let reopened = LiveCut::load(&root.join(REL))?;
    assert_eq!(reopened.term_counts(b"oldterm")?.physical, 0);
    assert_eq!(pin.term_counts(b"oldterm")?.live, 1);
    lab.0
        .publish_batch(&c, vec![put("hot", "oldterm", 2), put("other", "oldterm", 1)])?;
    lab.0.flush()?;
    let view = LiveCut::load(&root.join(REL))?;
    assert_eq!(view.term_counts(b"oldterm")?.live, 1);
    assert_eq!(view.term_counts(b"newterm")?.live, 1);
    drop(lab);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[cfg(all(test, feature = "experimental-v42", feature = "codec-probe"))]
#[test]
fn prefix15_pinned_tie_and_suffix() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("prefix15");
    let c = Context::background();
    let mut lab = WaveLab::new(&root, &c)?;
    lab.configure4213("purge")?;
    lab.0.publish_batch(&c, vec![put("hot", "oldterm", 1)])?;
    lab.0.flush()?;
    let pin = lab.0.snapshot()?;
    lab.0.publish_batch(&c, vec![put("hot", "newterm", 3)])?;
    lab.0.flush()?;
    lab.background15(false)?;
    lab.0.publish_batch(&c, vec![put("hot", "tied", 3)])?;
    lab.0.flush()?;
    let reopened = LiveCut::load(&root.join(REL))?;
    assert_eq!(reopened.term_counts(b"oldterm")?.physical, 0);
    assert_eq!(pin.term_counts(b"oldterm")?.live, 1);
    lab.0
        .publish_batch(&c, vec![put("hot", "oldterm", 2), put("other", "oldterm", 1)])?;
    lab.0.flush()?;
    let view = LiveCut::load(&root.join(REL))?;
    assert_eq!(view.term_counts(b"oldterm")?.live, 1);
    assert_eq!(view.term_counts(b"tied")?.live, 1);
    assert_eq!(view.term_counts(b"newterm")?.live, 1);
    drop(lab);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(all(test, feature = "experimental-v42", feature = "codec-probe"))]
#[test]
fn fused16_preserves_pinned_and_latest() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("fused16");
    let c = Context::background();
    let mut lab = WaveLab::new(&root, &c)?;
    lab.configure4213("pool2")?;
    lab.0.publish_batch(&c, vec![put("hot", "oldterm", 1)])?;
    lab.0.flush()?;
    let pin = lab.0.snapshot()?;
    for i in 2..=8 {
        lab.0.publish_batch(&c, vec![put("hot", &format!("newterm {i}"), i)])?;
        lab.0.flush()?;
    }
    assert!(lab.fused16() > 0);
    let reopened = LiveCut::load(&root.join(REL))?;
    assert_eq!(reopened.term_counts(b"oldterm")?.physical, 0);
    assert_eq!(pin.term_counts(b"oldterm")?.live, 1);
    lab.0
        .publish_batch(&c, vec![put("hot", "stale", 2), put("hot", "another", 8)])?;
    lab.0.flush()?;
    let view = LiveCut::load(&root.join(REL))?;
    assert_eq!(view.term_counts(b"stale")?.live, 0);
    assert_eq!(view.term_counts(b"another")?.live, 1);
    assert_eq!(view.term_counts(b"newterm")?.live, 1);
    drop(lab);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[cfg(all(test, feature = "experimental-v42", feature = "codec-probe"))]
#[test]
fn pair17_preserves_pinned_and_latest() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("pair17");
    let c = Context::background();
    let mut lab = WaveLab::new(&root, &c)?;
    lab.configure4213("read2")?;
    lab.0.publish_batch(&c, vec![put("hot", "oldterm", 1)])?;
    lab.0.flush()?;
    let pin = lab.0.snapshot()?;
    for i in 2..=8 {
        lab.0.publish_batch(&c, vec![put("hot", &format!("newterm {i}"), i)])?;
        lab.0.flush()?;
    }
    lab.background15(true)?;
    let reopened = LiveCut::load(&root.join(REL))?;
    assert_eq!(reopened.term_counts(b"oldterm")?.physical, 0);
    assert_eq!(pin.term_counts(b"oldterm")?.live, 1);
    lab.0
        .publish_batch(&c, vec![put("hot", "stale", 2), put("hot", "another", 8)])?;
    lab.0.flush()?;
    let view = LiveCut::load(&root.join(REL))?;
    assert_eq!(view.term_counts(b"stale")?.live, 0);
    assert_eq!(view.term_counts(b"another")?.live, 1);
    assert_eq!(view.term_counts(b"newterm")?.live, 1);
    drop(lab);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
