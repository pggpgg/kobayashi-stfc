Kobayashi
=========

This release includes the executable, the web interface, the game data,
the demo profile and an example simulation. You can use it offline.

Start the app
-------------

1. Check the SHA-256 digest of the archive against SHA256SUMS on the
   GitHub release page.
2. Extract the complete archive.
3. Open a terminal in the folder that contains the executable.
4. Run the command for your system.

   Windows PowerShell     .\kobayashi.exe serve
   Linux or macOS         ./kobayashi serve

5. Open http://localhost:3000 in your browser.
6. Press Ctrl+C in the terminal when you want to stop the server.

The macOS archive runs on Apple silicon. For an Intel Mac, build from source.

Try the demo from the command line
----------------------------------

Run these commands in the release folder. On Windows, use .\kobayashi.exe
in place of ./kobayashi. You do not need to start the server.

  ./kobayashi catalog hostiles "Jem'Hadar" --level 55
  ./kobayashi catalog officers "Ent-E Picard"
  ./kobayashi evaluate --input examples/crew.json

The example runs 100 fights with seed 42. Check the warnings in the JSON
response before you compare the results.

To replay a Workspace simulation, select Download request JSON in the
results. Supply the path to that file with --input. Use the same build,
catalogs and profile. The default profile for evaluate is demo.
Use --profile <id> for another local profile. Run ./kobayashi evaluate
--help for batch input.

Keep your data
--------------

The app saves player profiles in profiles/ under the runtime folder.
Back up your profiles before you replace an installation. Keep real
profiles, backups and sync tokens private.

The executable can find its data beside itself. To select a specific
runtime folder, set KOBAYASHI_HOME to the complete extracted folder.
