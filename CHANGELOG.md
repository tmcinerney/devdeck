# Changelog

## [0.7.0](https://github.com/tmcinerney/devdeck/compare/v0.6.2...v0.7.0) (2027-01-01)


### Features

* complete stack and process names on Tab ([#33](https://github.com/tmcinerney/devdeck/issues/33)) ([18d359d](https://github.com/tmcinerney/devdeck/commit/18d359db471468a1326580bcb3c9b0a36d4b401b))
* show disk use per worktree ([#31](https://github.com/tmcinerney/devdeck/issues/31)) ([8f6b922](https://github.com/tmcinerney/devdeck/commit/8f6b922be5c78a68aa1b79b4c931e138eff7d609))

## [0.6.2](https://github.com/tmcinerney/devdeck/compare/v0.6.1...v0.6.2) (2026-12-20)


### Bug fixes

* the pid-file test runs without /bin/sleep, as in the Nix build sandbox ([f6dea0c](https://github.com/tmcinerney/devdeck/commit/f6dea0c43d8dfb93a549a588de0aa2d7382a083d))

## [0.6.1](https://github.com/tmcinerney/devdeck/compare/v0.6.0...v0.6.1) (2026-12-20)


### Bug fixes

* the selected stack and process are one even highlight bar ([5e872d3](https://github.com/tmcinerney/devdeck/commit/5e872d3fa80d6ccec6351b5afae8f4e3cc546436))


### Documentation

* **site:** release summary skips site-scoped entries; site work never uses fix or feat ([d3aa3cf](https://github.com/tmcinerney/devdeck/commit/d3aa3cfab98315ce2959cf973bcf26089445b36b))

## [0.6.0](https://github.com/tmcinerney/devdeck/compare/v0.5.0...v0.6.0) (2026-12-20)


### Features

* worktrees shows one that a process works in as "in use" ([4d28bba](https://github.com/tmcinerney/devdeck/commit/4d28bba378566d860edbcb893a2410b67fd40c39))


### Bug fixes

* a log history too large for one reply is fetched with fewer lines ([4210b64](https://github.com/tmcinerney/devdeck/commit/4210b64749fe61937fd9c61f321621e62a00ad47))
* a task can be stopped, and quitting devdeck stops a task still running ([02884dc](https://github.com/tmcinerney/devdeck/commit/02884dcf929bb51dde8e61a82a21528ff3be8bfd))
* attach streams and task output keep flowing while the terminal is lent out ([d9fb206](https://github.com/tmcinerney/devdeck/commit/d9fb20643a8e77d49f043cea75177b90684e40f9))
* devdeck snapshot never copies to the clipboard ([cb45d3a](https://github.com/tmcinerney/devdeck/commit/cb45d3a3d31c6f841bedf31f7c88024c09b046d3))
* discovery reads only runtime folders this user owns ([1a9c982](https://github.com/tmcinerney/devdeck/commit/1a9c9821618689239fe156390ae0771485d3957f))
* down needs the stack named outright; restart-all skips never-started processes ([7b1ee8b](https://github.com/tmcinerney/devdeck/commit/7b1ee8b0fc81f4e20687416ae47d4de03b465b5c))
* down, up and attach refuse a stack whose folder runs a second profile ([fc5b55a](https://github.com/tmcinerney/devdeck/commit/fc5b55a8c35dc306601b43fb8df563bb857b27ec))
* running a task takes two presses of Enter ([e75a123](https://github.com/tmcinerney/devdeck/commit/e75a123f4b5eee9b110c58839a477b39547b6476))
* say when devenv is missing or too old, and where devdeck looked ([37f5e5f](https://github.com/tmcinerney/devdeck/commit/37f5e5f3300012a883eead9a7d9f8a0bc4656361))
* **site:** frames fit iPhone portrait and landscape ([84bdf31](https://github.com/tmcinerney/devdeck/commit/84bdf313b374a6520615f298c7b874ebe59223f8))
* **site:** frames shrink to fit where the browser rounds glyph widths ([cdf9239](https://github.com/tmcinerney/devdeck/commit/cdf9239dee0d5d63e8cc833500b0f49c3d37db63))
* **site:** light theme meets 4.5:1 contrast for links, captions and code ([1267070](https://github.com/tmcinerney/devdeck/commit/126707036739c14b30a343484370ec5868194bbb))
* **site:** preload the frame font so frames never lay out in a fallback ([abcec2a](https://github.com/tmcinerney/devdeck/commit/abcec2a58ecbebb694a818d14d6fb12193b92b8f))
* **site:** step frame text down where the browser snaps glyphs to whole pixels ([b26fc20](https://github.com/tmcinerney/devdeck/commit/b26fc201a8939c10f980177c49c440f0e16bcaca))
* **site:** stop mobile text autosizing from widening the frames ([e2532d3](https://github.com/tmcinerney/devdeck/commit/e2532d3d468b240eeaedeb02c913af63fc27213f))
* the HTTP check and port probe also try ::1 ([86d8f3b](https://github.com/tmcinerney/devdeck/commit/86d8f3b906a5984a2306c269113a54bd51459516))
* the merged flag no longer marks new branches and now sees squash merges ([df49699](https://github.com/tmcinerney/devdeck/commit/df4969993d58d5dc6d754eb75bc0d6401f699ddd))
* the worktree survey never takes git's index lock, and runs a few gits at a time ([ae47f5b](https://github.com/tmcinerney/devdeck/commit/ae47f5bc96b0c3add1a9a0034a762b6ffa6b6503))
* up and down return when the command exits, not when its daemon does ([69b0048](https://github.com/tmcinerney/devdeck/commit/69b00485f7282f8b7afe1b31d7151f1789291326))


### Performance

* an idle dashboard no longer redraws its whole log history every 150 ms ([0256da1](https://github.com/tmcinerney/devdeck/commit/0256da1e7e69975fe4a4440ed02120f243fb3690))


### Documentation

* link the product site from the README ([c7ad6e0](https://github.com/tmcinerney/devdeck/commit/c7ad6e09123eb37124d0fbc85126d8220bbebc0b))
* name the in-use worktree flag in the README, help and skill ([eeb2b6f](https://github.com/tmcinerney/devdeck/commit/eeb2b6f825ace17da68d6cb61016ac5acc7031f9))
* **site:** show only the latest release's highlights on the homepage ([be9d1e1](https://github.com/tmcinerney/devdeck/commit/be9d1e1a7f86a24cd576f2c79d34bae46270e668))
* **site:** try it with `devdeck demo` ([5c83af4](https://github.com/tmcinerney/devdeck/commit/5c83af478c4dd6642911cc3e337eab5b549f781f))

## [0.5.0](https://github.com/tmcinerney/devdeck/compare/v0.4.0...v0.5.0) (2026-12-20)


### Features

* `devdeck demo`, the dashboard over made-up stacks ([b9d36c1](https://github.com/tmcinerney/devdeck/commit/b9d36c16a73a32ab68b937cc47528d227708c5a4))


### Bug fixes

* `devdeck up` by path or from the folder runs behind the group's launch prefix ([b509d1c](https://github.com/tmcinerney/devdeck/commit/b509d1c080bee79318d70f14661f6bfa066933f9))
* a process that logs more often than every 250 ms no longer hides every log line ([4eaa6c5](https://github.com/tmcinerney/devdeck/commit/4eaa6c5ce15be67cb62e7c96e2ff753ceacd715c))
* a refused socket says why, and stops blaming the devenv version ([db9f8ef](https://github.com/tmcinerney/devdeck/commit/db9f8ef92547f4bb5936767c11c6fc26badcdc71))
* exit 1 for an answer, 2 for an error, and test the CLI against a fake manager ([4f0120c](https://github.com/tmcinerney/devdeck/commit/4f0120c7e383f0298ba669724780c933cadbd3bd))
* keys follow the frame on screen, not the terminal's size ([d4502a7](https://github.com/tmcinerney/devdeck/commit/d4502a7109d7d5b439acbda07ed9ccbf41ada139))
* live logs keep a character split across reads, and skip a line too long to hold ([dc6d25f](https://github.com/tmcinerney/devdeck/commit/dc6d25f24c22e9f1ecd8f80fb4bd55a5a4768c54))
* never SIGTERM a pid that is no longer devenv's manager ([93bb0cd](https://github.com/tmcinerney/devdeck/commit/93bb0cdbf02f7da7f4f68074cd2eb6658fdb8573))
* output into a closed pipe exits quietly instead of panicking ([5ee4831](https://github.com/tmcinerney/devdeck/commit/5ee48314888a6036bf0451baa3b125561288ecfb))
* SIGTERM and SIGHUP restore the terminal before devdeck leaves ([6477296](https://github.com/tmcinerney/devdeck/commit/647729641b1252b20168aa639e1933ab9c7002e2))


### Documentation

* **site:** deploy from Release, light theme, llms.txt, and a stricter build ([9daf6dd](https://github.com/tmcinerney/devdeck/commit/9daf6dd82be21633c3f545f9cc9445f8f1d2cb69))

## [0.4.0](https://github.com/tmcinerney/devdeck/compare/v0.3.0...v0.4.0) (2026-12-20)


### Features

* `devdeck mcp`, a Model Context Protocol server across every stack ([1e0ad27](https://github.com/tmcinerney/devdeck/commit/1e0ad27caee6c32f0a27510c24cd7b607e113920))
* a port map across every stack, with clashes (`P`, `devdeck ports`) ([79e7a5e](https://github.com/tmcinerney/devdeck/commit/79e7a5e366edbf37a0f0b3d2ab9d6a606145c3cd))
* a worktree view: every checkout of each repo, against main, with idle and merged flags ([bc900e8](https://github.com/tmcinerney/devdeck/commit/bc900e863c57b2f79b7c22ab509a4eedb99cb390))
* CPU and memory per process and per stack (`U`, `ps --usage`) ([eca571b](https://github.com/tmcinerney/devdeck/commit/eca571b6c5cdd1f2471e1a672a35b6f36210169c))
* groups of stacks by git remote owner, each with a launch prefix ([88bf962](https://github.com/tmcinerney/devdeck/commit/88bf962b25f1af45a6e8f14fb49155c5c0e6c88e))
* jump to a shell in the stack's env (`!`, `devdeck shell`) or its editor (`i`, `devdeck edit`) ([8929f34](https://github.com/tmcinerney/devdeck/commit/8929f34f9c6ff42df6a588aea16ae198a427b3e5))
* list and run a stack's devenv tasks (`devdeck tasks`, `devdeck run`, `b`) ([8321c42](https://github.com/tmcinerney/devdeck/commit/8321c4229ea268d717f0a898559814946b5f760c))
* list every folder devenv is allowed in, so stopped stacks can be started ([23ae08e](https://github.com/tmcinerney/devdeck/commit/23ae08ea64c3b530e2d1b8ca21efbfc3e66aa7b0))
* notify when a process crash-loops, through the terminal's own notifications ([5b58a18](https://github.com/tmcinerney/devdeck/commit/5b58a185184b88e22aed7f61474d232a34887109))
* open each stack with its log history, not just devenv's last 50 lines ([70bd28e](https://github.com/tmcinerney/devdeck/commit/70bd28ee82915ae2969a6ed6fd8b7d1f7fa9963e))
* the footer lists the keys that can act now, and y copies what it says ([6f18a0d](https://github.com/tmcinerney/devdeck/commit/6f18a0da79a9e0d36f051aa51f333a3df24db53d))
* the process table shows how long every phase has lasted ([d19a5f1](https://github.com/tmcinerney/devdeck/commit/d19a5f16958044489100cc030ee93ca91934d262))


### Bug fixes

* come back from attach to the dashboard as it was ([e244e79](https://github.com/tmcinerney/devdeck/commit/e244e79b58d510796093f053dfb3d059f014f76b))
* dashboard errors keep their cause ([0c052eb](https://github.com/tmcinerney/devdeck/commit/0c052eb2259a9191eba5a3f29353fbc3b30c6add))
* Esc never quits, and only Enter confirms a dialog ([013bbd0](https://github.com/tmcinerney/devdeck/commit/013bbd058e6d3128725f716dc072709336e84a4a))
* help fits any terminal: grouped by section, two columns when wide, scrolls ([08a856d](https://github.com/tmcinerney/devdeck/commit/08a856dc0d409f140765fa56bf630469beae17f8))
* mark processes that are off instead of leaving the count unexplained ([1c59e5e](https://github.com/tmcinerney/devdeck/commit/1c59e5e9dca1e90acb45f3975be0908d5e760f16))
* one odd attach event no longer stops live logs, and a failed attach says why ([273458f](https://github.com/tmcinerney/devdeck/commit/273458f42920b217a765251d436b0884595afd09))
* read up and down output while they run, so more than 64 KB no longer stalls them ([fc80c7c](https://github.com/tmcinerney/devdeck/commit/fc80c7c92fc7b2a02086ab94003eb6e7d1f86725))
* readable on light terminals, a clear focused selection, and NO_COLOR ([aea4400](https://github.com/tmcinerney/devdeck/commit/aea44005b2dfcd05dfe52fde616448f4b62738f0))
* say why the logs pane is empty and what to press ([111b672](https://github.com/tmcinerney/devdeck/commit/111b67285467e411c8408e5d61bea44082e810aa))
* strip hyperlinks and titles from log lines, and list worktrees once per repo ([01f7e55](https://github.com/tmcinerney/devdeck/commit/01f7e551493b0e85b638341e9c2d61e4fc9d26bf))
* T leaves every replayed line blank, including after a reconnect ([593b50e](https://github.com/tmcinerney/devdeck/commit/593b50ea55cc7ab03b2b828043ba151cf330a7f6))
* the header names the filters that hide log lines ([7caa573](https://github.com/tmcinerney/devdeck/commit/7caa57338f11b5be99084242c24d637fd73b413f))
* the narrow stack strip keeps the selected stack's health and count ([8a81096](https://github.com/tmcinerney/devdeck/commit/8a81096e527691804e265d86cb2b6bc977f85478))
* wrap log lines between words, and scroll cut lines sideways ([0301c85](https://github.com/tmcinerney/devdeck/commit/0301c85b123bb7183f9695cca6d916d3e4c843e2))


### Documentation

* a definition of done for UI changes ([50203b9](https://github.com/tmcinerney/devdeck/commit/50203b92eb85a8b93fb765c8e9c491e0e8d94fa1))
* add a product site built from devdeck's own demo frames ([5fb5a23](https://github.com/tmcinerney/devdeck/commit/5fb5a23cef0a9aa55089c8da1972e6f2a253ea29))
* **site:** plainer copy, phone-sized frames, recent changes from CHANGELOG.md ([282128e](https://github.com/tmcinerney/devdeck/commit/282128e9d4e21765fd3fd24c41f3a5c0ec64ecbf))
* **site:** self-host the full JetBrains Mono so terminal frames line up ([5d32747](https://github.com/tmcinerney/devdeck/commit/5d327476ea05631431e416ba61d22f65fd9d8947))

## [0.3.0](https://github.com/tmcinerney/devdeck/compare/v0.2.0...v0.3.0) (2026-12-20)


### Features

* log levels and filters, clear logs, attach returns to the dashboard, optional processes don't count ([#13](https://github.com/tmcinerney/devdeck/issues/13)) ([c7651ca](https://github.com/tmcinerney/devdeck/commit/c7651ca8402509fa6791725dc77a20c8f6d3209b))


### Documentation

* agent notes on the release environment and Release Please ([c9876c4](https://github.com/tmcinerney/devdeck/commit/c9876c46cbd6065e00433af2b724dc9f2dc24d65))

## [0.2.0](https://github.com/tmcinerney/devdeck/compare/v0.1.0...v0.2.0) (2026-12-19)


### Features

* **nix:** install the prebuilt release binary by default ([52d61b9](https://github.com/tmcinerney/devdeck/commit/52d61b94c9c95125ce87aad9b07b2b4e24aa35b4))
* **nix:** offer the public devdeck Cachix cache ([6a87ae2](https://github.com/tmcinerney/devdeck/commit/6a87ae20a39f03a4896382f48e46076918117fee))
* **release:** ship one universal macOS binary ([7a1d180](https://github.com/tmcinerney/devdeck/commit/7a1d1808a2b4d3de0be6975c19b56651a107507b))


### Bug fixes

* **nix:** generate completions after autoPatchelf on Linux ([c0a182c](https://github.com/tmcinerney/devdeck/commit/c0a182c9606189e1bcdedcc884d3d4fcbdebacbc))
* **nix:** patch the Linux binary before running it for completions ([8a004a9](https://github.com/tmcinerney/devdeck/commit/8a004a9ef8a0ba6c6976f320eda37de772c04cd3))
