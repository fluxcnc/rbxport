"""Starts the MCP server over stdio and checks its tools. Reads no library: python smoke.py <server.py>"""
import asyncio
import os
import sys

from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client

EXPECTED = {"database_search", "playlist_create", "cue_bulk_create", "phrase_hot_cues", "downbeat_check", "downbeat_fix",
            "cue_delete", "playlist_delete"}


async def main():
    env = dict(os.environ, RBXPORT_EMBEDDED="1", RBXPORT_ALLOW_EDITS="0")
    params = StdioServerParameters(command=sys.executable, args=[sys.argv[1]], env=env)
    async with stdio_client(params) as streams, ClientSession(*streams) as session:
        await session.initialize()
        names = {tool.name for tool in (await session.list_tools()).tools}
        assert EXPECTED <= names, EXPECTED - names
        # With Allow edits off, a commit is refused before anything opens the library.
        refused = await session.call_tool("playlist_create", {"name": "x", "commit": True, "preview_token": "x"})
        assert refused.isError and "Edits are off" in refused.content[0].text, refused.content
        print(len(names), "tools, edits refused while off")


asyncio.run(main())
