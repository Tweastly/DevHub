# third_party

`gophertunnel/` is github.com/sandertv/gophertunnel v1.63.0 (MIT, see its LICENSE), without
its tests, example, images and .github folder, with five changes. In `minecraft/listener.go`: `ListenConfig.DisableReaderLimits`, since a real
game in a big world asks for more than gophertunnel's 1024 sub-chunks in one
`SubChunkRequest` (the gate dropped the player: "slice length was too long: length of 1157";
a slice still can't be longer than its packet). In `minecraft/dial.go`: `Dialer.PrivateKey`,
the key the login is signed with. The gate logs in to a game server for a player over
NetherNet, where the connection's identity and the login must use the same key (the game
server compares them and drops the player with an empty message otherwise); gophertunnel
otherwise makes a new key inside `Dial`, after the identity is needed. In `minecraft/game_data.go`
and `minecraft/conn.go`: `GameData.RainLevel` and `LightningLevel`, the game server's weather
from its StartGame, which the gate gives the player when it moves them into the game server's
world (after « /logout », the portal stopped the rain). In `minecraft/dial.go` and `minecraft/conn.go`:
`Dialer.GameDataOnly`, a dial that ends once the game data is known (after ItemRegistry),
without waiting for the server to spawn the player: the gate's probe only reads the world's
data, and a spawn took the game server 4 to 10 s (seen in BDS's log), while the player waited
for the portal. In `minecraft/conn.go`: `Conn.StartGameHeld`, `ReleaseSpawn` and `Spawned`, a
start of game whose PlayStatus spawn waits for the proxy: the gate gives it once the game server
spawned the player, after the terrain (with the spawn right after the chunk radius, the game
opened the world before any chunk and said « the chunk is still loading »).

Used through `replace` in `../go.mod`. To update: copy the new version, remove the same
files, and apply the changes again (search for `PrivateKey` in `minecraft/dial.go` and
`DisableReaderLimits` in `minecraft/listener.go`, `RainLevel` in `minecraft/game_data.go` and
`minecraft/conn.go`, `GameDataOnly` in `minecraft/dial.go` and `minecraft/conn.go`, `StartGameHeld` in
`minecraft/conn.go`).
