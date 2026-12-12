#!/usr/bin/env nu
# Writes the cask for a published release into the Homebrew tap.
#   ./scripts/homebrew-tap.nu <repo> <tag> [--tap KustomApe/homebrew-tap]
#   ./scripts/homebrew-tap.nu --local dist/update.json   print the cask for a local build
#
# packaging/homebrew/Casks/audio3ditor.rb is the template: edit it here, not in the tap. It leaves
# out version and sha256, which come from the release's update.json. With TAP_TOKEN set, the tap is
# written with that token; otherwise with the ambient `gh` login.

const TEMPLATE = path self ../packaging/homebrew/Casks/audio3ditor.rb
const CASK_PATH = "Casks/audio3ditor.rb"

export def cask [template: string, feed: record]: nothing -> string {
    if ($feed.sha256? | describe) != string or ($feed.sha256 !~ '^[0-9a-f]{64}$') {
        error make {msg: "update.json has no SHA-256 checksum"}
    }
    let lines = $template | lines
    if ($lines | any {|line| $line =~ '^\s*(version|sha256)\s' }) {
        error make {msg: "the cask template must leave version and sha256 to the release"}
    }
    if ($lines | first) != 'cask "audio3ditor" do' {
        error make {msg: "the cask template must open with its cask block"}
    }
    [
        ($lines | first)
        $'  version "($feed.version)"'
        $'  sha256 "($feed.sha256)"'
        ""
        ...($lines | skip 1)
    ] | str join "\n" | $in + "\n"
}

def --wrapped gh-json [...args: string]: nothing -> any {
    let result = ^gh ...$args | complete
    if $result.exit_code != 0 {
        error make {msg: $"gh ($args | str join ' ') failed: ($result.stderr | str trim)"}
    }
    $result.stdout | from json
}

def publish [tap: string, content: string, version: string] {
    let existing = do { ^gh api $"repos/($tap)/contents/($CASK_PATH)" } | complete
    let sha = if $existing.exit_code == 0 { $existing.stdout | from json | get sha } else { null }
    if $sha != null {
        let current = $existing.stdout | from json | get content | str replace --all "\n" "" | decode base64 | decode
        if $current == $content {
            print $"($CASK_PATH) in ($tap) is already up to date"
            return
        }
    }
    let body = {message: $"feat\(audio3ditor\): update to ($version)", content: ($content | encode base64)}
    let body = if $sha == null { $body } else { $body | insert sha $sha }
    let put = $body | to json | ^gh api --method PUT $"repos/($tap)/contents/($CASK_PATH)" --input - | complete
    if $put.exit_code != 0 {
        error make {msg: $"Couldn't update ($CASK_PATH) in ($tap): ($put.stderr | str trim)"}
    }
    print $"Updated ($CASK_PATH) in ($tap) to ($version)"
}

def main [
    repo?: string                              # The app's repository, e.g. KustomApe/audio3ditor
    tag?: string                               # The release tag, e.g. v0.1.0
    --tap: string = "KustomApe/homebrew-tap"   # The tap repository
    --local: string                            # Print the cask for this update.json instead
] {
    let template = open --raw $TEMPLATE
    if $local != null {
        print --no-newline (cask $template (open $local))
        return
    }
    if $repo == null or $tag == null { error make {msg: "give the repository and the tag"} }
    let latest = (gh-json release view --repo $repo --json tagName).tagName
    if $latest != $tag {
        print $"::notice title=Homebrew tap::($tag) is no longer the latest release \(($latest) is\); leaving the tap alone"
        return
    }
    let download = ^gh release download $tag --repo $repo --pattern update.json --output - | complete
    if $download.exit_code != 0 {
        error make {msg: $"Couldn't download update.json for ($tag): ($download.stderr | str trim)"}
    }
    let feed = $download.stdout | from json
    if $feed.version != ($tag | str replace --regex '^v' '') {
        error make {msg: $"update.json names version ($feed.version), not ($tag)"}
    }
    let content = cask $template $feed
    let env_token = if "TAP_TOKEN" in $env { {GH_TOKEN: $env.TAP_TOKEN} } else { {} }
    with-env $env_token { publish $tap $content $feed.version }
}
