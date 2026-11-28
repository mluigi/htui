# htui keys

Every key htui binds by default, exactly as `htui --default-keys --print-keys` prints them: a
complete `keys.toml`. To change a key, copy its line into `keys.toml` in htui's configuration
directory and edit it there; list only what you change (README, [Changing keys](../README.md#changing-keys)).

In a `version = 2` file a `[global]` chord is reserved on every screen that offers it: binding it
to an action in a narrower table fails validation (htui exits with status 2 and names the clash and
the screen). For example `global.about` (the about panel) owns `f9`, so `[list] down = ["f9"]` is
refused: move that action to a free chord, or rebind the global action first. A file without
`version`, or with `version = 1`, gets the same error for a chord that was already global before
version 2, such as `f9`; a global chord version 2 added, such as `ctrl-pgdn` or `tab`, gives way to
it with a notice instead.

`Esc` is never configurable: a `version = 2` file cannot list it, and every row marked `Esc always`
keeps it whatever its list says (`[]` unbinds only the row's other chords). A `version = 1` file
that lists `Esc` on such a row still loads; `Esc` on any other row is refused in either version.
`ctrl-c` binds like any key: by default the first press opens the
leave dialog (`global.quit`) and a second one leaves (`leave.confirm`). htui refuses a file that
leaves `global.quit` or `leave.confirm` with no chord, and likewise `leave.stay`, `field.cancel`,
`overlay.close` and `editor.focus`. A `version = 1` file's `quit` keeps `ctrl-c` unless the file
binds `ctrl-c` elsewhere, so `quit = []` there leaves `ctrl-c`; in a `version = 2` file it is refused.

This page is generated. After a change to the key catalogue, replace the block below with the
output of `cargo run -q -p htui -- --default-keys --print-keys`; `cargo test -p htui --test
keys_file` fails until it matches.

```toml
# htui key bindings, as `htui --print-keys` prints them. htui reads keys.toml in its config
# directory: ~/.config/htui on Linux, ~/Library/Application Support/htui on macOS, %APPDATA%\htui
# on Windows. List only what you change: a list replaces that action's chords, [] unbinds it.
# Esc is never listed: a row marked "Esc always" keeps it whatever its list says. ctrl-c binds
# like any key. `htui --default-keys` ignores the file for one run.
version = 2

[global]
quit         = ["q", "ctrl-c"]           # quit
next_tab     = ["ctrl-pgdn"]             # next tab
prev_tab     = ["ctrl-pgup"]             # previous tab
select_tab_1 = ["1"]                     # select tab
select_tab_2 = ["2"]                     # select tab
select_tab_3 = ["3"]                     # select tab
select_tab_4 = ["4"]                     # select tab
select_tab_5 = ["5"]                     # select tab
select_tab_6 = ["6"]                     # select tab
select_tab_7 = ["7"]                     # select tab
select_tab_8 = ["8"]                     # select tab
select_tab_9 = ["9"]                     # select tab
help         = ["?", "f1"]               # help
about        = ["f9"]                    # about
workspaces   = ["w"]                     # workspaces
find         = ["ctrl-f"]                # find
waiting      = ["ctrl-w"]                # waiting
queue        = ["ctrl-q"]                # queue
next_pane    = ["tab", "ctrl-right"]     # next pane
prev_pane    = ["backtab", "ctrl-left"]  # previous pane

[overlay]
close = []  # close; Esc always

[list]
down   = ["j", "down"]  # down
up     = ["k", "up"]    # up
top    = ["g", "home"]  # top
bottom = ["G", "end"]   # bottom
fold   = ["enter"]      # fold

[pane]
scroll_down = ["J"]                      # scroll down
scroll_up   = ["K"]                      # scroll up
page_down   = ["pgdn"]                   # page down
page_up     = ["pgup"]                   # page up
next_subtab = ["l", "]", "shift-right"]  # next sub-tab
prev_subtab = ["h", "[", "shift-left"]   # previous sub-tab

[confirm]
yes = ["y"]  # yes
no  = ["n"]  # no; Esc always

[form]
next_field      = ["tab"]      # next field
prev_field      = ["backtab"]  # previous field
save            = ["ctrl-s"]   # save
external_editor = ["ctrl-e"]   # $EDITOR

[common]
edit    = ["e"]  # edit
new     = ["n"]  # new
delete  = ["d"]  # delete
clear   = ["c"]  # clear
reload  = ["r"]  # reload
back    = []     # back; Esc always
dismiss = []     # dismiss; Esc always

[editor]
focus = ["ctrl-4"]  # editor focus
abort = ["ctrl-x"]  # abort edit

[settings]
next_section = ["l", "]", "shift-right"]  # next section
prev_section = ["h", "[", "shift-left"]   # previous section

[settings.agents]
probe          = ["r"]              # probe
install        = ["i"]              # install
authenticate   = ["a"]              # authenticate
switch_box     = ["t"]              # this box
edit_paths     = ["m"]              # paths
open_link      = ["o"]              # open link
paste_redirect = ["p"]              # paste redirect
cancel         = ["x"]              # cancel
choose         = ["enter"]          # select
next_field     = ["tab", "down"]    # next field
prev_field     = ["backtab", "up"]  # previous field

[settings.hierarchy]
primary     = ["p"]              # make primary
choose_path = ["b"]              # choose path
infer       = ["i"]              # infer paths
memory      = ["m"]              # memory
documents   = ["o"]              # documents
archive     = ["a"]              # archive
next_field  = ["tab", "down"]    # next field
prev_field  = ["backtab", "up"]  # previous field

[settings.kinds]
new_graph  = ["N"]              # new graph
graph      = ["g"]              # edit graph
editor     = ["enter"]          # graph editor
next_field = ["tab", "down"]    # next field
prev_field = ["backtab", "up"]  # previous field

[settings.connection]
rebuild  = ["R"]      # rebuild cache
activate = ["enter"]  # run row

[settings.qdrant]
adopt = ["u"]  # use old URL

[settings.boxes]
edit_tags   = ["t"]  # edit tags
edit_quirks = ["e"]  # edit quirks
executor    = ["w"]  # executor
probe       = ["p"]  # probe
edit_spec   = ["s"]  # edit probe spec
log_level   = ["v"]  # worker log level
tools       = ["c"]  # code tools
install     = ["i"]  # install or update
cancel      = ["x"]  # cancel install

[settings.personas]
body       = ["b"]              # edit body
rules      = ["r"]              # edit rules
import     = ["I"]              # import
next_field = ["tab", "down"]    # next field
prev_field = ["backtab", "up"]  # previous field
back       = ["enter"]          # back; Esc always

[settings.secrets]
check      = ["t"]              # check
next_field = ["tab", "down"]    # next field
prev_field = ["backtab", "up"]  # previous field

[settings.queue]
edit = ["e", "enter"]  # edit

[settings.catalogue]
update = ["U"]  # update

[settings.targets]
probe      = ["p"]              # probe
retire     = ["d"]              # retire
agents     = ["a"]              # agents
install    = ["i"]              # install
cancel     = ["x"]              # cancel install
next_field = ["tab", "down"]    # next field
prev_field = ["backtab", "up"]  # previous field

[settings.memory]
body          = ["b"]              # edit body
all           = ["a"]              # all states
clash_edit    = ["e"]              # edit it
clash_replace = ["r"]              # replace it
detail        = ["enter"]          # why is this here
reconfirm     = ["c"]              # re-confirm
trust         = ["t"]              # trust/untrust
pin           = ["p"]              # pin and keys
next_field    = ["tab", "down"]    # next field
prev_field    = ["backtab", "up"]  # previous field

[settings.documents]
view        = ["enter"]          # view
new_version = ["v"]              # new version
scroll_down = ["J", "j"]         # scroll down
scroll_up   = ["K", "k"]         # scroll up
next_field  = ["tab", "down"]    # next field
prev_field  = ["backtab", "up"]  # previous field

[graph_editor]
add              = ["a"]              # add step
edit             = ["e", "enter"]     # edit
delete           = ["x"]              # delete step
connect          = ["c"]              # connect
open_links       = ["i"]              # links
undo             = ["u", "ctrl-z"]    # undo
redo             = ["U", "ctrl-r"]    # redo
zoom_in          = ["+"]              # zoom in
zoom_out         = ["-"]              # zoom out
zoom_fit         = ["="]              # fit
left             = ["left", "h"]      # select left
down             = ["down", "j"]      # select down
up               = ["up", "k"]        # select up
right            = ["right", "l"]     # select right
close            = []                 # close; Esc always
candidate_add    = ["alt-n"]          # add agent or part
candidate_remove = ["alt-d"]          # remove agent or part
candidate_up     = ["alt-up"]         # agent or part up
candidate_down   = ["alt-down"]       # agent or part down
open_part        = ["alt-e"]          # edit part
next_field       = ["tab", "down"]    # next field
prev_field       = ["backtab", "up"]  # previous field

[graph_editor.links]
edit   = ["e", "enter"]  # edit link
delete = ["x", "d"]      # delete link
close  = []              # back; Esc always

[concepts]
decisions = ["ctrl-d"]  # decisions only
project   = ["ctrl-p"]  # cycle project scope
reindex   = ["ctrl-r"]  # re-index scope
up        = ["up"]      # previous hit
down      = ["down"]    # next hit
why       = ["ctrl-e"]  # why search is unavailable

[workspaces]
open             = ["o"]              # open workspace
stop             = ["s"]              # stop runs
resume           = ["r"]              # resume runs
new              = ["N"]              # new workspace, project or component
target           = ["T"]              # default target
next_component   = ["J"]              # next component
prev_component   = ["K"]              # previous component
use              = ["u"]              # cycle use
update_catalogue = ["U"]              # update catalogue
start_stop       = ["space"]          # start or stop the component
yes              = ["y", "enter"]     # yes
next_field       = ["tab", "down"]    # next field
prev_field       = ["backtab", "up"]  # previous field

[migration]
yes = ["y", "Y"]  # yes
no  = ["n", "N"]  # no; Esc always

[waiting]
open = ["enter"]  # open step

[skills]
switch_view     = ["l", "]", "shift-right"]  # next view
prev_view       = ["h", "[", "shift-left"]   # previous view
prev_version    = [","]                      # older version
next_version    = ["."]                      # newer version
base            = ["b"]                      # diff base
diff            = ["d"]                      # diff
edit_externally = ["E"]                      # edit in $EDITOR
ask_agent       = ["ctrl-g"]                 # ask agent
tools_toggle    = ["space"]                  # switch on or off
tools_project   = ["p"]                      # next project
tools_probe     = ["t"]                      # refresh readiness

[skills.library]
import     = ["I"]              # import
info       = ["i"]              # rename
attach     = ["a"]              # attachments
next_field = ["tab", "down"]    # next field
prev_field = ["backtab", "up"]  # previous field

[skills.templates]
diff_default = ["D"]  # diff default

[skills.attach]
choose     = ["enter"]          # choose row
detach     = ["x"]              # detach
repo       = ["ctrl-r"]         # repo picker
next_field = ["tab", "down"]    # next field
prev_field = ["backtab", "up"]  # previous field

[skills.help]
prev_agent = ["up"]          # previous agent
next_agent = ["down"]        # next agent
accept     = ["enter", "y"]  # accept
cancel     = []              # cancel the turn; Esc always

[requirements]
new_area       = ["a"]              # new area
amend          = ["e"]              # amend
withdraw       = ["W"]              # withdraw
filter         = ["/"]              # filter
open           = ["enter"]          # go to
toggle_view    = ["v"]              # tree / graph
new            = ["N", "n"]         # new requirement
priority_must  = ["m"]              # priority must
priority_later = ["l"]              # priority later
next_field     = ["tab", "down"]    # next field
prev_field     = ["backtab", "up"]  # previous field

[backlog]
replay       = ["enter"]  # replay step
open_graph   = ["m"]      # open graph
filter       = ["f"]      # filter
clear_filter = ["F"]      # clear filter
new_item     = ["N"]      # new item
queue        = ["Q"]      # queue / dequeue
pause_queue  = ["P"]      # pause / resume queue

[backlog.runs]
next_step       = ["J"]       # next step
prev_step       = ["K"]       # previous step
approve         = ["a"]       # approve
reject          = ["x"]       # reject
retry           = ["r"]       # retry step
promote         = ["p"]       # promote to chat
select          = ["s"]       # select winner
accept          = ["A"]       # accept output
open            = ["o"]       # open output
cancel_run      = ["c"]       # cancel run
cleanup         = ["T"]       # retry cleanup
unblock         = ["u"]       # unblock
collect         = ["b"]       # collect branch
start_run       = ["R"]       # start run
start_run_on    = ["O"]       # run on box
close_out       = ["C"]       # close out
ask_coordinator = ["t"]       # ask coordinator
follow_up       = ["i"]       # follow up
toggle_view     = ["v"]       # list / flow
zoom_in         = ["+"]       # zoom in
zoom_out        = ["-"]       # zoom out
zoom_fit        = ["="]       # fit the run
scroll_down     = ["J", "j"]  # scroll down
scroll_up       = ["K", "k"]  # scroll up

[backlog.graph]
next_row  = ["J"]      # next row
prev_row  = ["K"]      # previous row
deeper    = ["+"]      # deeper
shallower = ["-"]      # shallower
reroot    = ["enter"]  # re-root

[backlog.docs]
next_row    = ["J"]              # next row
prev_row    = ["K"]              # previous row
add         = ["a"]              # new document
new_version = ["v"]              # new version
next_field  = ["tab", "down"]    # next field
prev_field  = ["backtab", "up"]  # previous field

[backlog.notes]
add = ["a"]  # add note

[backlog.prompt]
next_template = ["n"]  # next template
prev_template = ["p"]  # previous template

[backlog.reqs]
next_row  = ["J"]      # next row
prev_row  = ["K"]      # previous row
reconfirm = ["r"]      # reconfirm
cite      = ["c"]      # cite
uncite    = ["u"]      # uncite
pick      = ["enter"]  # pick
addresses = ["a"]      # addresses
reserves  = ["v"]      # reserves

[backlog.filter_form]
next_row   = ["j"]              # next row
prev_row   = ["k"]              # previous row
clear      = ["x"]              # clear
next_field = ["tab", "down"]    # next field
prev_field = ["backtab", "up"]  # previous field

[backlog.item]
theirs       = ["t", "T"]          # theirs wins
mine         = ["m", "M"]          # mine wins
switch_diff  = ["tab", "backtab"]  # body/paths
reject_draft = ["ctrl-r"]          # reject draft
next_field   = ["tab", "down"]     # next field
prev_field   = ["backtab", "up"]   # previous field

[chat]
compose     = ["i", "enter"]  # compose
next_agent  = ["a"]           # next agent
coordinator = ["c"]           # coordinator
end         = []              # end chat (twice); Esc always
thoughts    = ["t"]           # thoughts
top         = ["g"]           # top
bottom      = ["G"]           # bottom

[logs]
level  = ["v"]  # minimum level
follow = ["F"]  # follow
bottom = ["G"]  # newest

[activity]
open   = ["enter"]  # open the item or chat
filter = ["f"]      # all workspaces · needs you · failures · this workspace

[queue]
move_down = ["J"]      # move down
move_up   = ["K"]      # move up
pause     = ["P"]      # pause / resume
dequeue   = ["Q"]      # dequeue
open      = ["enter"]  # open

[picker]
open       = ["enter", "l"]      # open directory
parent     = ["h", "backspace"]  # parent directory
choose     = ["s"]               # choose
choose_dir = ["S"]               # choose this directory
go_to      = ["/"]               # go to path
hidden     = ["."]               # show hidden

[layout]
next_preset     = ["p"]               # next layout
prev_preset     = ["P"]               # previous layout
grow_list       = [">"]               # wider list
shrink_list     = ["<"]               # narrower list
grow_activity   = ["}", "ctrl-down"]  # larger activity
shrink_activity = ["{", "ctrl-up"]    # smaller activity
toggle_list     = ["f2", "alt-1"]     # show/hide list
toggle_activity = ["f3", "alt-2"]     # show/hide activity
zoom            = ["z"]               # zoom

[history]
back    = ["backspace", "alt-left"]  # back
forward = ["alt-right"]              # forward

[leave]
confirm = ["enter", "ctrl-c"]  # leave
stay    = ["n"]                # stay; Esc always
stop    = ["S"]                # stop gracefully first

[field]
submit         = ["enter"]      # submit
cancel         = []             # cancel; Esc always
left           = ["left"]       # cursor left
right          = ["right"]      # cursor right
home           = ["home"]       # line start
end            = ["end"]        # line end
delete_back    = ["backspace"]  # delete back
delete_forward = ["delete"]     # delete forward
line_up        = ["up"]         # line up
line_down      = ["down"]       # line down
page_up        = ["pgup"]       # page up
page_down      = ["pgdn"]       # page down

[choice]
prev   = ["left", "h"]   # previous option
next   = ["right", "l"]  # next option
toggle = ["space"]       # toggle

[answer]
option_1 = ["1"]  # answer
option_2 = ["2"]  # answer
option_3 = ["3"]  # answer
option_4 = ["4"]  # answer
option_5 = ["5"]  # answer
option_6 = ["6"]  # answer
option_7 = ["7"]  # answer
option_8 = ["8"]  # answer
option_9 = ["9"]  # answer

[compose]
scope_prev    = ["up"]          # previous scope
scope_next    = ["down"]        # next scope
talk          = ["tab"]         # talk it through
grow_width    = ["ctrl-right"]  # wider
shrink_width  = ["ctrl-left"]   # narrower
grow_height   = ["ctrl-down"]   # taller
shrink_height = ["ctrl-up"]     # shorter
maximise      = ["f11"]         # maximise
rewrite       = ["r"]           # rewrite
edit          = ["e"]           # edit
refines       = ["p"]           # refines
area          = ["a"]           # area
keep          = ["space"]       # keep/drop
create        = ["enter"]       # create
cancel        = []              # cancel; Esc always
```
