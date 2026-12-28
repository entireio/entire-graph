In a.php, `use function App\Helpers\{slug as s, title};` imports title, and
main() calls both s('a') and title('b'). Only CALLS main -> slug is emitted;
the call to title (helpers.php) is missing. Correct output would include CALLS
main -> helpers.php title as well.

check: lacks CALLS PHP:a.php:function:App.Use1.main -> PHP:helpers.php:function:App.Helpers.title
