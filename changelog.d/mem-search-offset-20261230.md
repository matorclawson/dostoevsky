bump: patch
`dostoevsky mem mcp`: each `mem_search` hit now carries its log `offset`, so an MCP-only client can read the record with `mem_fetch_slice`.
