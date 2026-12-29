"""MCP server for the Claude panel in rbxport. Windows only: it reads the app window through UI Automation."""
import os
import subprocess
import time
from pathlib import Path
from typing import Literal
import uiautomation as ui
import win32api
from contextlib import closing
import win32process
import win32gui
from mcp.server.fastmcp import FastMCP

app = FastMCP("rbxport")
HERE = Path(__file__).resolve().parent
# The Claude panel sets these three.
EMBEDDED = os.environ.get("RBXPORT_EMBEDDED") == "1"
EDITS_OFF = EMBEDDED and os.environ.get("RBXPORT_ALLOW_EDITS") != "1"
INSTALLED = r"C:\Program Files\rbxport\rbxport.exe"
CUSTOM = str(HERE.parent / "rbxport.exe")
EXE = os.environ.get("RBXPORT_EXE") or INSTALLED
Pane = Literal[1, 2]
SEARCH = "Search within this track list"
ui.SetGlobalSearchTimeout(3)


def window():
    handles = []
    def collect(hwnd, _):
        if win32gui.GetWindowText(hwnd) == "rbxport":
            handles.append(hwnd)
        return True
    win32gui.EnumWindows(collect, None)
    for hwnd in handles:
        pid = win32process.GetWindowThreadProcessId(hwnd)[1]
        with closing(win32api.OpenProcess(0x410, False, pid)) as handle:
            if win32process.GetModuleFileNameEx(handle, 0).lower() in {p.lower() for p in (EXE, INSTALLED, CUSTOM)}:
                return ui.ControlFromHandle(hwnd)
    return None


def check_write():
    """The embedded panel reloads the app after a turn, so only it may write while rbxport is open."""
    if EDITS_OFF:
        raise RuntimeError("Edits are off. The user can tick Allow edits in the Claude panel.")
    if not EMBEDDED and window():
        raise RuntimeError("Close rbxport first to avoid stale library state")


def document():
    w = window()
    if not w:
        raise RuntimeError("Use open_rbxport first.")
    doc = w.DocumentControl()
    if not doc.Exists(4):
        raise RuntimeError("Waiting for the rbxport interface. Retry once loaded.")
    return doc


@app.tool()
def open_rbxport() -> str:
    """Start the installed desktop app if it is closed."""
    if window():
        return "Already running"
    subprocess.Popen([EXE], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                     stderr=subprocess.DEVNULL)
    return "Started"


@app.tool()
def preview_status() -> list[str]:
    """Read preview player labels, track details and time display in UI order."""
    player = document().GroupControl(Name="Preview player")
    return [c.Name for c, depth in ui.WalkControl(player)
            if c.ControlTypeName == "TextControl" or c.Name in ("Play", "Pause")]


@app.tool()
def preview_control(action: Literal["Play", "Pause", "Next track", "Previous track"]) -> str:
    """Activate the requested transport button on preview deck A. May produce audio."""
    deck = document().GroupControl(Name="Deck A transport")
    button = deck.ButtonControl(Name=action)
    if not button.Exists(1) or not button.IsEnabled:
        raise ValueError("Button unavailable. Check preview_status.")
    button.GetInvokePattern().Invoke()
    return "Requested " + action


@app.tool()
def library_tree(pane: Pane = 1) -> list[str]:
    """Read exposed playlist, folder or history labels in the current source."""
    tree = document().TreeControl(foundIndex=pane)
    return [c.Name for c, depth in ui.WalkControl(tree)
            if c.ControlTypeName == "TreeItemControl"]


@app.tool()
def visible_tracks(pane: Pane = 1, limit: int = 30) -> list[dict[str, str]]:
    """Read up to 100 rendered tracks in pane 1 or 2, including offscreen buffer rows."""
    if not 1 <= limit <= 100:
        raise ValueError("Use a limit from 1 to 100")
    grid = document().DataGridControl(foundIndex=pane)
    if not grid.Exists(1):
        return []
    parts = grid.GetChildren()
    if len(parts) < 2:
        return []
    keys = [c.Name.split(" Resize ")[0] for c in parts[0].GetChildren()]
    results = []
    for row in parts[1].GetChildren()[:limit]:
        cells = [c.Name for c in row.GetChildren()]
        if len(cells) != len(keys):
            results.append({"row": row.Name})
        else:
            results.append({k:v for k,v in zip(keys,cells)
                            if v and k not in ("Artwork","Preview","Rating")})
    return results


@app.tool()
def search_tracks(query: str, pane: Pane = 1) -> list[dict[str, str]]:
    """Replace the pane's search filter using its current scope. Empty query clears it.
    Returns rendered results. For large lists, recheck visible_tracks after filtering."""
    field = document().EditControl(Name=SEARCH, foundIndex=pane).GetValuePattern()
    field.SetValue(query)
    time.sleep(0.6)
    if field.Value != query:
        raise RuntimeError("Filter did not update")
    return visible_tracks(pane)


import json
import os
import shutil
import win32file
from pathlib import Path
from threading import Lock

BRIDGE = next((p for p in (HERE / "rbx_bridge.exe", HERE.parent / "target/release/rbx_bridge.exe") if p.exists()), HERE / "rbx_bridge.exe")
BACKUPS = Path(os.environ["LOCALAPPDATA"]) / "rbxport-mcp/backups"
operation = Lock()


def bridge(**payload):
    with operation:
        result = subprocess.run([str(BRIDGE)], input=json.dumps(payload),
                                capture_output=True, encoding="utf-8", creationflags=subprocess.CREATE_NO_WINDOW)
    if result.returncode:
        raise RuntimeError(result.stderr.strip() or f"Bridge exited {result.returncode}")
    return json.loads(result.stdout)


@app.tool()
def database_search(query: str, limit: int = 20) -> dict:
    """Find installed library tracks by title, artist, album or exact database ID. Empty lists first tracks."""
    if not 1 <= limit <= 200:
        raise ValueError("Choose 1 to 200 results")
    return bridge(op="find", query=query, limit=limit)


@app.tool()
def database_edit(track_id: str,
                  field: Literal["title","artist","album","genre","label","comment","rating"],
                  value: str, expected: str | None = None, commit: bool = False) -> dict:
    """Preview one direct metadata change. To apply, pass commit=true and expected=current field text from preview. Rating is 0-5. Close rbxport and rekordbox before applying. Backs up the database."""
    if not track_id.isdecimal() or len(value)>2000 or chr(0) in value:
        raise ValueError("Invalid track ID or value")
    if field=="rating" and value not in list("012345"):
        raise ValueError("Use a rating of 0 through 5")
    if field=="title" and not value.strip():
        raise ValueError("Title is required")
    if commit:
        if expected is None:
            raise ValueError("Supply the previous field value as expected")
        check_write()
    return bridge(op="edit",id=track_id,field=field,value=value,commit=commit,
                  expected=int(expected) if field=="rating" and expected is not None else expected,
                  dest=str(BACKUPS))


@app.tool()
def usb_devices() -> list[dict]:
    """List removable Windows volumes with their current serial numbers, free space and catalog status."""
    devices=[]
    for root in win32api.GetLogicalDriveStrings().split(chr(0)):
        if not root or win32file.GetDriveType(root)!=win32file.DRIVE_REMOVABLE:
            continue
        try:
            label, serial, _, _, fs=win32api.GetVolumeInformation(root)
            devices.append(dict(drive=root[:2], label=label,serial=f"{serial & 0xffffffff:08X}",
                                filesystem=fs, free_bytes=shutil.disk_usage(root).free,
                                pioneer=(Path(root)/"PIONEER").exists()))
        except (OSError,win32api.error):
            continue
    return devices


@app.tool()
def usb_export(drive: str, serial: str, playlist: str, track_ids: list[str], commit: bool=False) -> dict:
    """Preview a DJ USB export from ordered database IDs. Use drive and serial from usb_devices. Commit writes audio, available analysis and catalogs in additive mode. Use a new playlist name. Back up existing media first."""
    device=next((d for d in usb_devices() if d["drive"]==drive.upper() and d["serial"]==serial.upper()),None)
    if not device or device["filesystem"].lower() not in ("fat32","exfat"):
        raise ValueError("Select a current FAT32 or exFAT removable drive and matching serial")
    if not track_ids or len(set(track_ids))!=len(track_ids) or not all(i.isdecimal() for i in track_ids):
        raise ValueError("Provide unique database track IDs in order")
    if not playlist.strip() or len(playlist)>100 or any(ord(c)<32 or c in '/\\' for c in playlist):
        raise ValueError("Use a playlist name of 1-100 characters without path separators")
    args=dict(op="export",serial=device["serial"],ids=track_ids,name=playlist.strip(),dest=device["drive"]+chr(92))
    preview=bridge(**args,commit=False)
    if not commit:
        return dict(preview,device=device,mode="additive")
    if EDITS_OFF:
        check_write()
    if device["pioneer"] and window():
        raise RuntimeError("Close rbxport before updating an existing device library")
    if not any(d["drive"]==device["drive"] and d["serial"]==device["serial"] for d in usb_devices()):
        raise RuntimeError("USB changed during preview")
    return bridge(**args,commit=True)

@app.tool()
def playlist_list(query: str = "", offset: int = 0, limit: int = 100) -> dict:
    """Find playlists and folders by name. Returns IDs and parent IDs. Pages contain up to 500 items."""
    return bridge(op="playlist_list", query=query, offset=offset, limit=limit)


@app.tool()
def playlist_read(playlist_id: str, offset: int = 0, limit: int = 100) -> dict:
    """Read regular tracks in order or smart rules and their evaluated matches. Offset starts at zero."""
    return bridge(op="playlist_read", id=playlist_id, offset=offset, limit=limit)


def library_change(commit, preview_token, **args):
    if commit:
        if not preview_token:
            raise ValueError("Preview first and supply preview_token")
        check_write()
    return bridge(**args, dest=str(BACKUPS), commit=commit, token=preview_token)


@app.tool()
def playlist_create(name: str, track_ids: list[str] | None = None, parent_id: str = "root",
                    folder: bool = False, commit: bool = False, preview_token: str = "") -> dict:
    """Create a regular playlist with optional ordered database IDs, or an empty folder. Preview first, then repeat with commit=true and preview_token. Close rbxport and rekordbox for writes."""
    return library_change(commit, preview_token, op="playlist_create",
                           action="folder" if folder else "create", name=name,
                           parent=parent_id, ids=track_ids or [])


@app.tool()
def playlist_edit(playlist_id: str, action: Literal["rename","move","add","remove","reorder","replace"],
                  track_ids: list[str] | None = None, name: str = "", parent_id: str = "",
                  commit: bool = False, preview_token: str = "") -> dict:
    """Rename or move a playlist/folder, append or remove track IDs, reorder all IDs, or replace all tracks ([] clears). Use parent_id='root' for top level. Preview first, then repeat with commit=true and preview_token. Close rbxport and rekordbox for writes."""
    if action == "move" and not parent_id:
        raise ValueError("Supply destination folder ID or root")
    if action == "replace" and track_ids is None:
        raise ValueError("Specify track_ids explicitly, including [] to clear")
    if (action != "rename" and name) or (action != "move" and parent_id):
        raise ValueError("Use name only for rename and parent_id only for move")
    return library_change(commit, preview_token, op="playlist_edit", id=playlist_id,
                           action=action, name=name, parent=parent_id, ids=track_ids or [])


from datetime import date
from decimal import Decimal
import re
from pydantic import BaseModel, ConfigDict, model_validator


class SmartCondition(BaseModel):
    """Use strings for values. Duration is seconds, BPM is decimal, rating is 0-5, color is 0-8, myTag uses a tag ID."""
    model_config = ConfigDict(extra="forbid")
    field: Literal["artist","album","albumArtist","originalArtist","composer","remixer",
                   "mixName","genre","label","key","title","comment","fileName","bpm",
                   "rating","color","play_count","duration","year","date_added",
                   "date_created","date_released","myTag"]
    operator: Literal["equals","not_equals","greater","less","between","in_last",
                      "not_in_last","contains","not_contains","starts_with","ends_with"]
    value: str
    upper: str = ""
    unit: Literal["","day","month"] = ""

    @model_validator(mode="after")
    def validate_values(self):
        values = [self.value, self.upper] if self.operator == "between" else [self.value]
        if any(any(ord(c)<32 for c in v) for v in values):
            raise ValueError("No control characters in rules")
        if self.operator in ("in_last","not_in_last"):
            if not self.unit or not re.fullmatch(r"[1-9][0-9]{0,5}",self.value):
                raise ValueError("Relative dates require a positive count and day or month")
        elif self.field.startswith("date_"):
            if any(date.fromisoformat(v).isoformat()!=v for v in values) or values!=sorted(values):
                raise ValueError("Use ascending YYYY-MM-DD dates")
        elif self.field == "myTag":
            if not re.fullmatch(r"-?[0-9]{1,10}",self.value) or not -(2**31)<=int(self.value)<2**32:
                raise ValueError("Use a My Tag ID from smart_playlist_tags")
        elif self.field in ("bpm","rating","color","year","duration","play_count"):
            pattern = r"[0-9]{1,7}(?:\.[0-9]{1,2})?" if self.field=="bpm" else r"[0-9]{1,9}"
            if not all(re.fullmatch(pattern,v) for v in values):
                raise ValueError("Use nonnegative integers or BPM with up to two decimals")
            numbers=list(map(Decimal,values))
            if numbers!=sorted(numbers) or numbers[-1]>{"rating":5,"color":8,"year":9999}.get(self.field,999999999):
                raise ValueError("Invalid field value or reversed range")
        return self


@app.tool()
def smart_playlist_tags(query: str = "") -> dict:
    """Find My Tag IDs by tag or category name for myTag contains/not_contains rules."""
    return bridge(op="playlist_tags", query=query)


@app.tool()
def smart_playlist_create(name: str, conditions: list[SmartCondition], logic: Literal["all","any"]="all",
                          parent_id: str="root", commit: bool=False, preview_token: str="") -> dict:
    """Create a dynamic playlist. Use upper for between, unit for relative dates. Preview returns match count and sample tracks. Close rbxport and rekordbox and repeat with commit=true and preview_token to save."""
    return library_change(commit, preview_token, op="playlist_create", action="smart_create",
                           name=name, parent=parent_id, ids=[], logic=logic,
                           conditions=[c.model_dump() for c in conditions])


@app.tool()
def smart_playlist_edit(playlist_id: str, conditions: list[SmartCondition], logic: Literal["all","any"],
                        commit: bool=False, preview_token: str="") -> dict:
    """Replace the complete rule set. Read playlist_read first and include conditions to retain. Preview then repeat with commit=true and preview_token. For rename or move use playlist_edit."""
    return library_change(commit, preview_token, op="playlist_edit", action="smart_edit",
                           id=playlist_id, ids=[], logic=logic,
                           conditions=[c.model_dump() for c in conditions])


@app.tool()
def my_tag_list(query: str = "", track_id: str = "") -> dict:
    """List categories and My Tags in order, optionally filtered by name. Pass a database track ID to see its assignments."""
    return bridge(op="tag_list", ids=[], query=query, track=track_id)


@app.tool()
def my_tag_create(category_id: str, name: str, commit: bool=False, preview_token: str="") -> dict:
    """Create a named My Tag in an existing category from my_tag_list. Preview then repeat with commit=true and preview_token. Close rbxport and rekordbox before writing."""
    return library_change(commit, preview_token, op="tag_create", category=category_id,
                          name=name, ids=[])


@app.tool()
def my_tag_edit(tag_id: str, action: Literal["rename","move"], name: str="",
                category_id: str="", index: int | None=None, commit: bool=False,
                preview_token: str="") -> dict:
    """Rename a tag or category by ID, or move a tag to category_id at a zero-based index (default end). Preview then repeat with commit=true and preview_token."""
    if action=="rename" and (category_id or index is not None):
        raise ValueError("Rename takes only the new name")
    if action=="move" and (name or not category_id or (index is not None and index<0)):
        raise ValueError("Move requires a category ID and optional nonnegative index")
    return library_change(commit, preview_token, op="tag_"+action, id=tag_id,
                          category=category_id, name=name, index=index, ids=[])


@app.tool()
def my_tag_reorder(ordered_ids: list[str], commit: bool=False, preview_token: str="") -> dict:
    """Reorder all categories or all tags in one category. Include every sibling ID exactly once. Preview then repeat with commit=true and preview_token."""
    if not ordered_ids:
        raise ValueError("Provide the complete order")
    return library_change(commit, preview_token, op="tag_reorder", id=ordered_ids[0], ids=ordered_ids)


@app.tool()
def my_tag_assign(track_id: str, action: Literal["add","remove","replace"], tag_ids: list[str],
                  commit: bool=False, preview_token: str="") -> dict:
    """Edit a track's My Tags. Add/remove preserve other tags. Replace sets the entire list ([] clears). Preview then repeat with commit=true and preview_token after closing rbxport and rekordbox."""
    if len(tag_ids)!=len(set(tag_ids)):
        raise ValueError("Provide unique tag IDs")
    return library_change(commit, preview_token, op="tag_assign", track=track_id, mode=action, ids=tag_ids)


class MetadataFields(BaseModel):
    """Only supplied fields change. Empty text clears optional fields. Rating 0 clears stars."""
    model_config = ConfigDict(extra="forbid", strict=True)
    title: str | None = None
    artist: str | None = None
    album: str | None = None
    genre: str | None = None
    label: str | None = None
    key: str | None = None
    year: int | None = None
    color: Literal["", "Pink", "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple"] | None = None
    comment: str | None = None
    rating: int | None = None


class MetadataGroup(BaseModel):
    """Apply these fields to every database track ID in this group."""
    model_config = ConfigDict(extra="forbid")
    track_ids: list[str]
    fields: MetadataFields


@app.tool()
def database_bulk_edit(groups: list[MetadataGroup], offset: int = 0,
                       commit: bool = False, preview_token: str = "") -> dict:
    """Edit track metadata in the installed library. Use each ID once. Rating is 0-5. Year 0 and an empty color clear them. Color is the rekordbox track color. Key must already exist in the library (for example 6A). Preview 100 changed tracks per page. Close rbxport and rekordbox and repeat with commit=true and preview_token for ALL pages. Mixed edits save per field. Check complete."""
    if offset < 0:
        raise ValueError("Offset starts at zero")
    return library_change(commit, preview_token, op="metadata_bulk", offset=offset,
                          groups=[group.model_dump(exclude_none=True) for group in groups])


class TagAssignmentGroup(BaseModel):
    """Apply one action to all listed database tracks. Each track may occur in only one group."""
    model_config = ConfigDict(extra="forbid")
    track_ids: list[str]
    action: Literal["add", "remove", "replace"]
    tag_ids: list[str]


class BulkTagEdit(BaseModel):
    """Rename a tag/category or move a tag. Index is zero-based after removing the tag, default end."""
    model_config = ConfigDict(extra="forbid")
    tag_id: str
    action: Literal["rename", "move"]
    name: str = ""
    category_id: str = ""
    index: int | None = None

    @model_validator(mode="after")
    def validate_edit(self):
        if self.action == "rename" and (not self.name.strip() or self.category_id or self.index is not None):
            raise ValueError("Rename requires only a tag or category ID and name")
        if self.action == "move" and (self.name or not self.category_id or (self.index is not None and self.index < 0)):
            raise ValueError("Move requires a category ID and optional nonnegative index")
        return self


@app.tool()
def my_tag_bulk_assign(groups: list[TagAssignmentGroup], offset: int = 0,
                       commit: bool = False, preview_token: str = "") -> dict:
    """Add, remove or replace My Tags across tracks. Replace with [] clears tags. Preview up to 100 changes per page. Close rbxport and rekordbox, repeat with token and commit=true for ALL pages. Each change saves separately. Check complete."""
    if offset < 0:
        raise ValueError("Offset starts at zero")
    return library_change(commit, preview_token, op="tag_bulk_assign", offset=offset,
                          groups=[group.model_dump() for group in groups])


@app.tool()
def my_tag_bulk_edit(edits: list[BulkTagEdit], offset: int = 0,
                     commit: bool = False, preview_token: str = "") -> dict:
    """Rename multiple tags/categories and move tags in the supplied order. Preview up to 100 changes per page. Close rbxport and rekordbox, repeat with token and commit=true for ALL pages. Each change saves separately. Check complete."""
    if offset < 0:
        raise ValueError("Offset starts at zero")
    return library_change(commit, preview_token, op="tag_bulk_edit", offset=offset,
                          edits=[edit.model_dump() for edit in edits])


HotPad = Literal["A","B","C","D","E","F","G","H","I","J","K","L","M","N","O","P"]


@app.tool()
def cue_list(track_id: str) -> dict:
    """Read memory and hot cues, loop endpoints, IDs, comments and palette indices. Times are milliseconds. Null pad denotes memory."""
    return bridge(op="cue_list", track_id=track_id)


@app.tool()
def cue_create(track_id: str, position_ms: int, pad: HotPad | None = None,
               comment: str | None = None, color: int | None = None,
               commit: bool = False, preview_token: str = "") -> dict:
    """Create a memory point (omit pad) or hot cue A-P, at exact milliseconds. Memory colors 0-7, hot colors 1-64. Preview then close rbxport and rekordbox and repeat with commit=true and preview_token. Check complete."""
    if not 0 <= position_ms <= 4294967295:
        raise ValueError("Position must be nonnegative milliseconds within the track")
    return library_change(commit, preview_token, op="cue_create", track_id=track_id,
                          position_ms=position_ms, pad=pad, comment=comment, color=color)


@app.tool()
def cue_edit(track_id: str, cue_id: str, position_ms: int | None = None,
             pad: HotPad | None = None, comment: str | None = None, color: int | None = None,
             commit: bool = False, preview_token: str = "") -> dict:
    """Edit a point's time, comment (empty clears), color (memory 0-7, hot 1-64, -1 resets) or hot pad. Moving pads shifts intervening hot cues. Inspect other_pad_changes. Close rbxport and rekordbox and repeat with commit=true and preview_token. Check complete."""
    if position_ms is not None and not 0 <= position_ms <= 4294967295:
        raise ValueError("Position must be nonnegative milliseconds within the track")
    return library_change(commit, preview_token, op="cue_edit", track_id=track_id, cue_id=cue_id,
                          position_ms=position_ms, pad=pad, comment=comment, color=color)


class CueTemplate(BaseModel):
    """One point in milliseconds. Omit pad for memory, use A-P for hot cues."""
    model_config = ConfigDict(extra="forbid", strict=True)
    position_ms: int
    pad: HotPad | None = None
    comment: str | None = None
    color: int | None = None


class CueCreateGroup(BaseModel):
    """Apply all points in order to each listed track."""
    model_config = ConfigDict(extra="forbid")
    track_ids: list[str]
    cues: list[CueTemplate]


class CueUpdate(BaseModel):
    """Use cue_list IDs. Only supplied fields change. Empty comment clears, -1 resets color."""
    model_config = ConfigDict(extra="forbid", strict=True)
    track_id: str
    cue_id: str
    position_ms: int | None = None
    pad: HotPad | None = None
    comment: str | None = None
    color: int | None = None


@app.tool()
def cue_bulk_create(groups: list[CueCreateGroup], offset: int = 0,
                    commit: bool = False, preview_token: str = "") -> dict:
    """Create memory and hot cues on multiple tracks. Colors are memory 0-7 or hot 1-64. Occupied pads and duplicate memory times block the batch. Preview 100 changes per page. Close rbxport and rekordbox and repeat with commit=true and preview_token for all pages. Check complete."""
    if offset < 0 or any(not group.track_ids or not group.cues for group in groups):
        raise ValueError("Provide tracks and cues in each group and a nonnegative offset")
    items = [dict(track_id=track, **cue.model_dump(exclude_none=True))
             for group in groups for track in group.track_ids for cue in group.cues]
    return library_change(commit, preview_token, op="cue_bulk_create", items=items, offset=offset)


@app.tool()
def cue_bulk_edit(edits: list[CueUpdate], offset: int = 0,
                  commit: bool = False, preview_token: str = "") -> dict:
    """Edit memory and hot cues in order across tracks. Use each cue ID once. Pad moves shift intervening cues. Inspect other_pad_changes. Preview 100 changes per page. Close rbxport and rekordbox and repeat with commit=true and preview_token for all pages. Check complete."""
    items = [edit.model_dump(exclude_none=True) for edit in edits]
    if offset < 0 or any(len(item) <= 2 for item in items):
        raise ValueError("Supply at least one change per cue and a nonnegative offset")
    return library_change(commit, preview_token, op="cue_bulk_edit", items=items, offset=offset)


class LoopTemplate(BaseModel):
    """Exact millisecond endpoints or a beat count calculated from library BPM."""
    model_config = ConfigDict(extra="forbid", strict=True)
    start_ms: int
    end_ms: int | None = None
    beats: float | None = None
    pad: HotPad | None = None
    active: bool = False
    comment: str | None = None
    color: int | None = None

    @model_validator(mode="after")
    def check_length(self):
        if (self.end_ms is None) == (self.beats is None):
            raise ValueError("Provide either end_ms or beats")
        return self


class LoopGroup(BaseModel):
    track_ids: list[str]
    loops: list[LoopTemplate]
    model_config = ConfigDict(extra="forbid")


class LoopUpdate(BaseModel):
    """Use the cue_id from cue_list. Moving start alone preserves loop duration."""
    model_config = ConfigDict(extra="forbid", strict=True)
    track_id: str
    cue_id: str
    start_ms: int | None = None
    end_ms: int | None = None
    beats: float | None = None
    pad: HotPad | None = None
    active: bool | None = None
    comment: str | None = None
    color: int | None = None


def loop_item(loop):
    data = loop.model_dump(exclude_none=True)
    if "start_ms" in data:
        data["position_ms"] = data.pop("start_ms")
    return data


@app.tool()
def loop_bulk_create(groups: list[LoopGroup], offset: int = 0,
                     commit: bool = False, preview_token: str = "") -> dict:
    """Create memory loops (omit pad) or hot loops A-P. Use start_ms with end_ms or beats (constant library BPM, multiples of 1/32). One active memory loop per track. Preview 100 changes per page, then close rbxport and rekordbox and repeat with commit=true and preview_token for all pages. Check complete."""
    if offset < 0 or any(not g.track_ids or not g.loops for g in groups):
        raise ValueError("Supply tracks and loops and a nonnegative offset")
    items = [dict(track_id=t, **loop_item(loop)) for g in groups for t in g.track_ids for loop in g.loops]
    return library_change(commit, preview_token, op="loop_bulk_create", items=items, offset=offset)


@app.tool()
def loop_bulk_edit(edits: list[LoopUpdate], offset: int = 0,
                   commit: bool = False, preview_token: str = "") -> dict:
    """Edit existing loops by cue ID. Start alone preserves duration. Use end_ms or beats to resize. Active memory loops replace the prior active loop. Inspect pad shifts and deactivated_loop_ids. Close rbxport and rekordbox and repeat with commit=true and preview_token for all pages. Check complete."""
    items = [loop_item(e) for e in edits]
    if offset < 0 or any(len(item) <= 2 for item in items):
        raise ValueError("Supply an edit for every loop and a nonnegative offset")
    return library_change(commit, preview_token, op="loop_bulk_edit", items=items, offset=offset)


DOWNBEAT = HERE / ".downbeat/Scripts/python.exe"


class DownbeatMove(BaseModel):
    """Beat 1 moves this many beats later: 1, 2 or 3 renumber the bar; a .5 also slides the grid half a beat."""
    model_config = ConfigDict(extra="forbid")
    track_id: str
    move_beats: Literal[0.5, 1, 1.5, 2, 2.5, 3, 3.5]


@app.tool()
def downbeat_check(track_ids: list[str]) -> dict:
    """Listen to 1 to 100 tracks and check whether beat 1 of each beat grid lands on the real downbeat. Read-only, about a second per track. Verdicts: ok; probably_ok = thin evidence but nothing points elsewhere; off = two independent signals agree on another beat, so offer downbeat_fix with move_beats; unsure = they disagree, so ask the user to listen and never fix it unasked; no_clear_beat = beatless, or the grid does not follow the beat. Loop-based techno is the hardest to judge. This does not check BPM or drift."""
    ids = list(dict.fromkeys(track_ids))
    if not 1 <= len(ids) <= 100:
        raise ValueError("Choose 1 to 100 tracks per call")
    if not DOWNBEAT.exists():
        raise RuntimeError("The downbeat detector is not installed. Close rbxport and run setup.ps1 -Downbeat in the claude-tools folder.")
    tracks = bridge(op="downbeat_grids", ids=ids)["tracks"]
    ready = [t for t in tracks if "error" not in t]
    result = subprocess.run([str(DOWNBEAT), "-I", str(HERE / "downbeat.py")],
                            input=json.dumps({"tracks": ready}), capture_output=True, encoding="utf-8",
                            timeout=1800, creationflags=subprocess.CREATE_NO_WINDOW)
    if result.returncode:
        raise RuntimeError("Detector failed: " + result.stderr.strip()[-500:])
    found = {r["id"]: r for r in map(json.loads, result.stdout.splitlines())}
    counts, rows = {}, []
    for t in tracks:
        r = found.get(t["id"], {"error": t.get("error", "No result")})
        verdict = r.get("verdict", "error")
        counts[verdict] = counts.get(verdict, 0) + 1
        row = {"track_id": t["id"], "artist": t["artist"], "title": t["title"], "bpm": t["bpm"], "verdict": verdict}
        if t["locked"]:
            row["locked"] = True
        row.update({k: v for k, v in r.items() if k not in ("id", "verdict") and v is not None})
        rows.append(row)
    return {"counts": counts, "tracks": rows}


@app.tool()
def downbeat_fix(moves: list[DownbeatMove], commit: bool = False, preview_token: str = "") -> dict:
    """Move beat 1 of the beat grid on up to 100 tracks, using move_beats from downbeat_check or what the user heard. BPM and cues stay as they are; analysis files are backed up. To undo a whole-beat move, move 4 minus that number. Preview, then close rbxport and rekordbox and repeat with commit=true and preview_token. Check complete. Tracks already on a deck must be loaded again."""
    return library_change(commit, preview_token, op="downbeat_shift", items=[m.model_dump() for m in moves])


@app.tool()
def phrase_hot_cues(track_ids: list[str] | None = None, playlist_id: str = "",
                    commit: bool = False, preview_token: str = "") -> dict:
    """Make hot cues for intros, breakdowns and drops from the phrase analysis stored with each track. Give track_ids, or a playlist_id for every track in a normal or smart playlist (use this when the user selected more tracks than you were given IDs for, after confirming the playlist). INTRO becomes Intro (green), DOWN or BRIDGE becomes Breakdown (blue), CHORUS becomes Drop (red). Uses free pads A-H and never changes existing cues. Statuses: ready; no_phrases = rekordbox must analyze the track with PHRASE on, rbxport cannot create phrases; phrases_do_not_match_grid = the grid changed since, so analyze phrases again; nothing_to_add. The preview shows up to 25 tracks; the counts cover all. Preview, then close rbxport and rekordbox and repeat with commit=true and preview_token. Check complete."""
    if bool(track_ids) == bool(playlist_id):
        raise ValueError("Give either track_ids or playlist_id")
    ids = list(track_ids or [])
    while playlist_id:
        page = playlist_read(playlist_id, len(ids), 500)
        ids += [t["id"] for t in page["tracks"]]
        if not page["tracks"] or len(ids) >= page["total"]:
            break
    if not ids:
        raise ValueError("No tracks")
    result = library_change(commit, preview_token, op="phrase_cues", ids=ids)
    rows = result.pop("rows", [])
    result.pop("completed", None)
    if rows:
        ready = [r for r in rows if r["status"] == "ready"]
        rest = [r for r in rows if r["status"] != "ready"]
        result["ready"] = ready[:25]
        result["skipped"] = [{k: r[k] for k in ("track_id", "artist", "title", "status", "error") if k in r} for r in rest[:25]]
        result["not_listed"] = {"ready": max(len(ready) - 25, 0), "skipped": max(len(rest) - 25, 0)}
    return result


class CueRef(BaseModel):
    """One cue from cue_list."""
    model_config = ConfigDict(extra="forbid")
    track_id: str
    cue_id: str


@app.tool()
def cue_delete(cues: list[CueRef] | None = None, track_ids: list[str] | None = None,
               kind: Literal["hot", "memory", "all"] | None = None,
               commit: bool = False, preview_token: str = "") -> dict:
    """Delete cues and loops: either exact cues from cue_list, or every hot, memory or all cues on track_ids. Cannot be undone here; the database is backed up. Preview, tell the user exactly what will go, and get their agreement to this deletion. Then close rbxport and rekordbox and repeat with commit=true and preview_token. Check complete."""
    if bool(cues) == bool(track_ids) or bool(track_ids) != bool(kind):
        raise ValueError("Give either cues, or track_ids with a kind")
    items = [c.model_dump() for c in cues] if cues else [{"track_id": t} for t in track_ids]
    return library_change(commit, preview_token, op="cue_delete", items=items, kind=kind or "")


@app.tool()
def playlist_delete(playlist_ids: list[str], commit: bool = False, preview_token: str = "") -> dict:
    """Delete playlists, smart playlists or folders. A folder takes everything inside it along: see also_deletes. The tracks stay in the library. Cannot be undone here; the database is backed up. Preview, tell the user exactly what will go, and get their agreement to this deletion. Then close rbxport and rekordbox and repeat with commit=true and preview_token. Check complete."""
    return library_change(commit, preview_token, op="playlist_delete", ids=playlist_ids)


if __name__ == "__main__":
    app.run(transport="stdio")
