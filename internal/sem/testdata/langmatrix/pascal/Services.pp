{$mode objfpc}
unit Services;
interface
type
  TBase = class
  end;
  IView = interface
    procedure Show;
  end;
  TService = class
    procedure Run;
  end;
implementation
procedure TService.Run;
begin
end;
end.
