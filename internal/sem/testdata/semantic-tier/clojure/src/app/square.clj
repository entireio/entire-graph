(ns app.square
  (:require [app.shapes :as s]))

(defrecord Square [w]
  s/Shape
  (area [this] (* w w))
  (scale [this k] (Square. (* w k))))
