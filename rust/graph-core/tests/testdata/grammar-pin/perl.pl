# Valid Perl constructs that the pinned grammar must keep.
# pin: function Ledger.add
# pin: function Ledger.new
# pin: function main.helper
# pin: module Ledger
# pin: module main
package Ledger;
use strict;
use warnings;

sub new {
    my ($class, %args) = @_;
    return bless {%args}, $class;
}

sub add {
    my ($self, $amount) = @_;
    $self->{total} += $amount;
    return $self;
}

package main;

sub helper { return 1 }
