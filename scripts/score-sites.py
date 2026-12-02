#!/usr/bin/env python3
"""Score fault sites of recorded scenarios against the answers written before the runs.

    scripts/score-sites.py RECORDER_BINARY DIR [DIR ...]

For every valid recording (its .result.json says valid), runs `analyze --json` with the
given binary and counts real fault sites found and false fault sites. Prints one line per
directory and, with -v, the sites per scenario.
"""
import glob, json, subprocess, sys

def sites(binary, bundle):
    out = subprocess.run([binary, 'analyze', bundle, '--json'], capture_output=True, text=True, check=True)
    return {s['service'] for s in json.loads(out.stdout)['report']['sites']}

def main(argv):
    verbose = '-v' in argv
    args = [a for a in argv if a != '-v']
    binary, dirs = args[0], args[1:]
    for d in dirs:
        found = expected = false = scored = 0
        for bundle in sorted(glob.glob(d + '/*.autopsy')):
            result = json.load(open(bundle[:-len('.autopsy')] + '.result.json'))
            if not result.get('valid', True):
                continue
            want = set(result['expected'].get('sites', []))
            got = sites(binary, bundle)
            scored += 1
            expected += len(want); found += len(want & got); false += len(got - want)
            if verbose:
                print(f"  {result['scenario']:32s} expected {sorted(want)} got {sorted(got)}")
        print(f"{d}: {scored} valid recordings, real sites found {found}/{expected}, false sites {false}")

if __name__ == '__main__':
    main(sys.argv[1:])
