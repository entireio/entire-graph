# Valid PowerShell constructs that the pinned grammar must keep.
# pin: class Ledger
# pin: function Get-Total
# pin: function Select-Even
# pin: method Ledger.Add
function Get-Total {
    param([int[]]$Values)
    ($Values | Measure-Object -Sum).Sum
}

class Ledger {
    [int]$Total = 0
    [void] Add([int]$Amount) { $this.Total += $Amount }
}

filter Select-Even { if ($_ % 2 -eq 0) { $_ } }
