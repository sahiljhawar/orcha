-- Everything orcha asks of a Rex server, run with `rex do -e`. One script run
-- replaces many `rex` commands, so a remote host costs one connection.
-- rex.args.cmd picks the job: panes, show, open or watch.
local TERM = "com.superlogical.terminal"
local a = rex.args

-- Calls about a session are refused until the script is attached to it.
local function attach(sid)
  local _, err = rex.session.attach{ session_id = sid }
  return err
end

local function sessions()
  local l, err = rex.call("session.list", {})
  if err then error(err, 0) end
  return l.sessions or {}
end

-- The Rex app showing this session, or any app.
local function app_for(sid)
  local l = rex.call("client.list", {})
  local any
  for _, c in ipairs(l and l.clients or {}) do
    if c.info and c.info.kind == "app" then
      any = any or c.client_id
      for _, s in ipairs(c.session_ids or {}) do
        if s == sid then return c.client_id end
      end
    end
  end
  return any
end

-- Focusing a block only changes focus inside its session, so the app is also
-- told to switch to that session and window.
local function show(sid, window, block)
  local app = app_for(sid)
  if app then
    rex.call("client.perform", { client_id = app, action = "session.select", args = { session_id = sid, window_id = window } })
  end
  local _, err = rex.session.focus_block{ session_id = sid, block_id = block }
  if err then error(err, 0) end
end

local jobs = {}

-- Every terminal pane: the Claude session in it, its process ids and the state
-- Claude reported. Servers too old for a method answer nil, and that field is
-- left out.
function jobs.panes()
  local out = {}
  for _, s in ipairs(sessions()) do
    local sid = s.session_id
    local l = not attach(sid) and rex.session.list_blocks{ session_id = sid }
    for _, b in ipairs(l and l.blocks or {}) do
      if b.window_id and b.creator_name == TERM then
        local q = { session_id = sid, block_id = b.block_id }
        local p = { session = sid, window = b.window_id, block = b.block_id, pids = {} }
        local resume = rex.block.call(TERM, "program_resume_records", q)
        for _, r in ipairs(resume and resume.records or {}) do
          if r.program == "claude" then
            for i, word in ipairs(r.command or {}) do
              if word == "--resume" then p.claude = r.command[i + 1] end
            end
          end
        end
        local proc = rex.block.call(TERM, "process", q)
        for _, k in ipairs{ "foreground", "child" } do
          if proc and proc[k] then p.pids[#p.pids + 1] = proc[k].pid end
        end
        local status = rex.block.call(TERM, "program_status", q)
        for _, r in ipairs(status and status.records or {}) do
          if (r.app == "claude-code" or r.effective_app == "claude-code") and p.state ~= "blocked" then
            p.state = r.state
          end
        end
        out[#out + 1] = p
      end
    end
  end
  return { panes = out }
end

function jobs.show()
  local err = attach(a.session)
  if err then error(err, 0) end
  show(a.session, a.window, a.block)
end

-- Open a tab that resumes a session, in the current Rex session if there is one.
function jobs.open()
  local options = { cwd = a.cwd }
  -- Older remote servers ignore `command`, so there it is typed into a shell.
  -- A login shell runs it, since `claude` is often only on the PATH set there.
  if not a.typed then
    options.command = { os.getenv("SHELL") or "/bin/sh", "-lic", "exec claude --resume " .. a.id }
  end
  local layout = rex.layout.block{ flavor = TERM .. ".shell", options = options }

  local list, sid = sessions(), nil
  for _, s in ipairs(list) do
    if s.session_id == rex.session_id then sid = s.session_id end
  end
  sid = sid or (list[1] and list[1].session_id)

  local window, block
  if sid then
    local err = attach(sid)
    if err then error(err, 0) end
    local w, werr = rex.session.new_window{ session_id = sid, window_label = a.label, layout = layout }
    if werr then error(werr, 0) end
    window, block = w.window_id, w.block_ids[1]
  else
    local s, serr = rex.call("session.create", { label = "orcha", initial_windows = { { window_label = a.label, layout = layout } } })
    if serr then error(serr, 0) end
    sid = s.session_id
    window, block = s.initial_windows[1].window_id, s.initial_windows[1].block_ids[1]
    local err = attach(sid)
    if err then error(err, 0) end
  end
  if a.typed then
    local _, err = rex.block.call(TERM, "write", { session_id = sid, block_id = block, data = "claude --resume " .. a.id .. "\r" })
    if err then error(err, 0) end
  end
  show(sid, window, block)
end

-- Print a line whenever Claude's state changes in any pane (run with --all).
-- The event also fires for each new status message, which is not a change here.
function jobs.watch()
  local last = {}
  local function note(block, state)
    if block and last[block] ~= state then
      last[block] = state
      io.stdout:write("changed\n")
      io.stdout:flush()
    end
  end
  rex.on("terminal.program_status_changed", function(ctx, ev)
    local r = ev.record or {}
    if r.app == "claude-code" or r.effective_app == "claude-code" then note(ctx.block_id, r.state) end
  end)
  rex.on("terminal.program_status_removed", function(ctx, ev) note(ctx.block_id, nil) end)
end

return jobs[a.cmd]()
