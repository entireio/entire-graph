unit Main;
interface
uses
  Services, Vcl.Forms;
type
  TPoint = record
    X, Y: Integer;
  end;
  TMain = class(TBase, IView)
    procedure Click(Sender: TObject);
    procedure Show;
  end;
implementation
uses Metrics;
procedure TMain.Click(Sender: TObject);
var
  Worker: TService;
begin
  Worker.run;
  Self.Show();
  Metrics.Refresh;
end;
procedure TMain.Show;
begin
  Refresh;
end;
end.
