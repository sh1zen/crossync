param(
    [Parameter(Mandatory)] [ValidateCount(5, 5)] [string[]] $Runs,
    [Parameter(Mandatory)] [string] $OutputPath,
    [ValidateSet('All', 'AtomicArray', 'AtomicVec', 'AtomicHashMap')] [string] $Component = 'All',
    [switch] $CollectionParity,
    [switch] $RequireWins,
    [switch] $SuiteParity,
    [ValidateCount(5, 5)] [string[]] $IncomingRuns
)

$ErrorActionPreference = 'Stop'
$invariant = [Globalization.CultureInfo]::InvariantCulture
$thirdParty = 'Crossbeam', 'DashMap', 'parking_lot', 'spin'
$collectionRows = @{ AtomicVec = 61; AtomicHashMap = 23 }
$collectionComparable = @{ AtomicVec = 57; AtomicHashMap = 22 }
if ($CollectionParity -ne $collectionRows.ContainsKey($Component)) {
    throw 'Collection parity requires -CollectionParity with -Component AtomicVec or AtomicHashMap'
}
if ($RequireWins -and !$CollectionParity) {
    throw '-RequireWins requires collection parity mode'
}
if ($SuiteParity -and $Component -ne 'All') {
    throw '-SuiteParity requires the full suite'
}
if ($IncomingRuns -and !$SuiteParity) {
    throw '-IncomingRuns requires -SuiteParity'
}
$allBaselines = $CollectionParity -or $SuiteParity
$expectedRows = if ($SuiteParity) {
    417
} elseif ($CollectionParity) {
    $collectionRows[$Component]
} elseif ($Component -eq 'AtomicArray') {
    65
} else {
    333
}
$baselines = if ($allBaselines) { @('std') + $thirdParty } else { $thirdParty }
$paths = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)

function Read-Runs([string[]] $Files) {
    $measurements = [Collections.Generic.Dictionary[string, object]]::new([StringComparer]::Ordinal)
    foreach ($run in $Files) {
        $path = (Resolve-Path -LiteralPath $run).Path
        if (-not $paths.Add($path)) { throw "Run supplied twice ($path)" }
        $keys = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($row in Import-Csv -LiteralPath $path -Delimiter "`t") {
            if ($Component -ne 'All' -and $row.component -ne $Component) { continue }
            $fields = $row.component, $row.operation, $row.workload, $row.unit, $row.library, $row.implementation
            if ($fields -contains $null -or $fields -contains '' -or
                    $row.library -cnotin (@('crossync', 'std') + $thirdParty)) {
                throw "Malformed benchmark row ($path)"
            }
            $key = $fields -join "`t"
            if (-not $keys.Add($key)) { throw "Duplicate measurement ($path) $key" }
            $value = [double]::Parse($row.median, $invariant)
            if ([double]::IsNaN($value) -or [double]::IsInfinity($value) -or $value -lt 0) {
                throw "Invalid measurement ($path) $key"
            }
            if (-not $measurements.ContainsKey($key)) {
                $measurements[$key] = [Collections.Generic.List[double]]::new(5)
            }
            $measurements[$key].Add($value)
        }
        if ($keys.Count -eq 0) { throw "Empty run ($path)" }
    }
    foreach ($item in $measurements.GetEnumerator()) {
        if ($item.Value.Count -ne 5) { throw "Measurement missing from a run $($item.Key)" }
    }
    return ,$measurements
}

$measurements = Read-Runs $Runs
if ($IncomingRuns) {
    $incoming = Read-Runs $IncomingRuns
    if ($measurements.Count -ne $incoming.Count) { throw 'Incoming and candidate measurement counts differ' }
    foreach ($key in $measurements.Keys) {
        if (-not $incoming.ContainsKey($key)) {
            throw "Measurement missing from the incoming suite $key"
        }
    }
}

$medians = foreach ($item in $measurements.GetEnumerator()) {
    $rowComponent, $operation, $workload, $unit, $library, $implementation = $item.Key.Split("`t")
    $sorted = $item.Value.ToArray()
    [array]::Sort($sorted)
    [pscustomobject]@{
        Key = $rowComponent, $operation, $workload, $unit -join "`t"
        MeasurementKey = $item.Key
        Component = $rowComponent
        Operation = $operation
        Workload = $workload
        Unit = $unit
        Library = $library
        Implementation = $implementation
        Median = $sorted[2]
    }
}

if ($SuiteParity) {
    $retryRows = @($medians | Where-Object { $_.Library -ceq 'crossync' -and $_.Unit -ceq 'retries/item' })
    if ($retryRows.Count -ne 30) {
        throw "Expected 30 retry rows, found $($retryRows.Count). Use complete suite runs."
    }
}

$rows = @(foreach ($group in $medians | Group-Object -Property Key -CaseSensitive) {
    $crossync = @($group.Group | Where-Object Library -CEQ crossync)
    if ($crossync.Count -ne 1) { throw "Expected one crossync implementation for $($group.Name)" }
    if ($crossync[0].Unit -eq 'retries/item') { continue }
    $best = $group.Group | Where-Object { $_.Library -cin $baselines } |
        Sort-Object Median, Implementation | Select-Object -First 1
    if ($null -eq $best -and !$allBaselines) { continue }

    $own = $crossync[0]
    $status = if ($null -eq $best) {
        'no baseline'
    } elseif ($own.Median -lt $best.Median) {
        'faster'
    } elseif ($own.Median -eq $best.Median) {
        'tied'
    } else {
        'slower'
    }
    $result = [ordered]@{
        Component = $own.Component
        Operation = $own.Operation
        Workload = $own.Workload
        Unit = $own.Unit
        Crossync = $own.Median.ToString('R', $invariant)
    }
    if ($allBaselines) {
        $result.FastestBaseline = $best.Implementation
        $result.BaselineMedian = if ($best) { $best.Median.ToString('R', $invariant) }
    } else {
        $result.FastestThirdParty = $best.Implementation
        $result.ThirdPartyMedian = $best.Median.ToString('R', $invariant)
    }
    $result.Gap = if ($best) { ($own.Median - $best.Median).ToString('R', $invariant) }
    $result.Status = $status
    if ($IncomingRuns) {
        $before = $incoming[$own.MeasurementKey]
        $after = $measurements[$own.MeasurementKey]
        $changes = @(for ($run = 0; $run -lt 5; $run++) { $after[$run] - $before[$run] })
        $result.SlowerPairs = @($changes | Where-Object { $_ -gt 0 }).Count
        [array]::Sort($changes)
        $result.PairedMedianChange = $changes[2].ToString('R', $invariant)
    }
    [pscustomobject]$result
})

if ($rows.Count -ne $expectedRows) {
    throw "Expected $expectedRows rows for $Component, found $($rows.Count). Use complete runs for the selected scope."
}
$wins = @($rows | Where-Object Status -eq 'faster').Count
$ties = @($rows | Where-Object Status -eq 'tied').Count
$losses = @($rows | Where-Object Status -eq 'slower').Count
$comparable = $wins + $ties + $losses
$expectedComparable = if ($SuiteParity) { 402 } elseif ($CollectionParity) { $collectionComparable[$Component] }
if ($allBaselines -and $comparable -ne $expectedComparable) {
    throw "Expected $expectedComparable comparable rows for $Component, found $comparable."
}
$rows | Sort-Object Component, Operation, Workload, Unit |
    Export-Csv -LiteralPath $OutputPath -Delimiter "`t" -NoTypeInformation
if ($allBaselines) {
    if ($RequireWins) {
        Write-Output "$wins/$comparable strict wins, $ties ties, $losses losses, $($expectedRows - $comparable) without baselines"
    } else {
        Write-Output "$($wins + $ties)/$comparable at parity ($wins wins, $ties ties), $losses losses, $($expectedRows - $comparable) without baselines"
    }
    if ($losses -ne 0 -or ($RequireWins -and $ties -ne 0)) { exit 1 }
} else {
    Write-Output "$wins/$expectedRows strict wins, $ties ties, $losses losses"
    if ($wins -ne $expectedRows) { exit 1 }
}
