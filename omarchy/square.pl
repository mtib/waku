#!/usr/bin/env perl
# Strip rounded corners and shadows from GPUI builder chains. Run on a build copy, never on the checkout:
# keeping it out of the branch is what makes rebasing onto a new upstream release painless.
# usage: square.pl file.rs...
use strict; use warnings; local $/; my $n = 0;
for my $f (@ARGV) {
  open my $h, '<', $f or die "$f: $!"; my $s = <$h>; close $h;
  my $c = ($s =~ s/\s*\.(?:rounded(?:_\w+)?|shadow(?:_\w+)?)(\((?:[^()]++|(?1))*\))//g) or next;
  $n += $c; open $h, '>', $f or die "$f: $!"; print $h $s; close $h;
}
print "squared $n calls\n"; die "nothing matched, did upstream change?\n" if $n < 100;
