. ./lib.ps1
Import-Module -Name "$PSScriptRoot\Jobs.psd1"
filter Select-Ready { Get-State }
function Invoke-Deploy {
    select-ready | Send-Job
    Write-Host "done"
}
class Runner {
    [void] Run() { Invoke-Deploy }
}
Invoke-Deploy
