unit Metrics;
interface
procedure Refresh;
function Value: Integer;
implementation
procedure Refresh;
begin
  WriteLn(Value());
end;
function Value: Integer;
begin
  Result := 42;
end;
end.
