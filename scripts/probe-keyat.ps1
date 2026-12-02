param(
    [int[]]$KeyAt = @(),
    [int]$KeyCount = 3
)
Write-Host ("KeyAt.Count = {0}" -f $KeyAt.Count)
Write-Host ("KeyAt       = {0}" -f ($KeyAt -join '|'))
Write-Host ("KeyCount    = {0}" -f $KeyCount)
if ($KeyAt.Count -eq 0) {
    Write-Host "-> empty: the list did not arrive, so the key press never fires"
} else {
    Write-Host "-> arrived"
}