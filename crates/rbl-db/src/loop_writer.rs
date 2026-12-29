// Included in rbl-db's write module to reuse its write guards, backups and USN tracking.
impl Writer {
    pub fn mcp_loop_timing(
        &mut self,
        track: &str,
        cue: Option<&str>,
        kind: u8,
        start: u32,
        end: u32,
        size: u32,
    ) -> Result<String> {
        if start >= end || kind > 17 || (size != 0 && (size >> 16 == 0 || size & 65535 == 0)) {
            return Err(DbError::WriteRefused("Invalid loop".into()));
        }
        self.prepare()?;
        let id = match cue {
            Some(id) => id.to_owned(),
            None => self.unused_id_below("djmdCue", MAX_CUE_ID)?,
        };
        let uuid = self.rng.uuid4();
        let stamp = time::now();
        let tx = self
            .library
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let usn = next_usn(&tx)?;
        let rows = if cue.is_some() {
            tx.execute(
                "UPDATE djmdCue SET InMsec=?1,OutMsec=?2,BeatLoopSize=?3,
                 InFrame=0,InMpegFrame=0,InMpegAbs=0,OutFrame=NULL,OutMpegFrame=NULL,OutMpegAbs=NULL,
                 CueMicrosec=NULL,InPointSeekInfo=NULL,OutPointSeekInfo=NULL,rb_local_usn=?4,updated_at=?5
                 WHERE ID=?6 AND ContentID=?7 AND rb_local_deleted=0 AND OutMsec>InMsec",
                params![start,end,size,usn,stamp,id,track])?
        } else {
            tx.execute(
                "INSERT INTO djmdCue (ID,ContentID,InMsec,InFrame,InMpegFrame,InMpegAbs,OutMsec,
                 Kind,Color,ColorTableIndex,ActiveLoop,Comment,BeatLoopSize,ContentUUID,UUID,
                 rb_data_status,rb_local_data_status,rb_local_deleted,rb_local_synced,rb_local_usn,created_at,updated_at)
                 SELECT ?1,ID,?2,0,0,0,?3,?4,?5,0,0,'',?6,UUID,?7,0,0,0,0,?8,?9,?9 FROM djmdContent
                 WHERE ID=?10 AND rb_local_deleted=0 AND UUID IS NOT NULL AND NOT EXISTS
                 (SELECT 1 FROM djmdCue WHERE ContentID=?10 AND rb_local_deleted=0 AND
                  ((?4=0 AND Kind IN (0,4) AND InMsec=?2) OR (?4<>0 AND Kind=?4)))",
                params![id,start,end,kind,if kind==0 {255} else {-1},size,uuid,usn,stamp,track])?
        };
        if rows != 1 {
            return Err(DbError::WriteRefused(
                "Loop target unavailable or occupied".into(),
            ));
        }
        set_counter(&tx, usn)?;
        tx.commit()?;
        Ok(id)
    }
}
